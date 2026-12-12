//! Local mail mutations only. This module is not a fallback for provider operations.

use crate::{StoreError, Workspace};
use rusqlite::{
    Connection, OptionalExtension, TransactionBehavior, params, params_from_iter, types::Value,
};
use serde::{Deserialize, Serialize};
use std::{collections::BTreeSet, path::Path};
use unicode_casefold::UnicodeCaseFold;

const CONNECTED: &str =
    "This selection includes connected or server-backed mail. No local changes were made.";
const FOLDER_CONNECTED: &str =
    "This folder is not an independent local folder. No local changes were made.";
const FOLDER_MISSING: &str = "This local folder no longer exists.";
const UNSAFE_WRITE: &str =
    "The workspace has a trigger or cascading action that makes this local edit unsafe.";
const CONNECTED_ROW: &str = "(account_id IS NOT NULL OR remote_key IS NOT NULL
    OR remote_folder_id IS NOT NULL OR local_destination_id IS NOT NULL
    OR restore_destination_id IS NOT NULL OR folder='remote' OR folder LIKE 'remote:%'
    OR restore_folder='remote' OR restore_folder LIKE 'remote:%'
    OR EXISTS (SELECT 1 FROM main.provider_jobs j WHERE j.resource_type='mail' AND j.resource_id=messages.id))";

type Result<T> = std::result::Result<T, StoreError>;

#[derive(Debug, Deserialize)]
#[serde(tag = "action", rename_all = "snake_case", deny_unknown_fields)]
pub enum LocalMailAction {
    SetRead {
        ids: Vec<i64>,
        read: bool,
    },
    SetStarred {
        ids: Vec<i64>,
        starred: bool,
    },
    SetFlagged {
        ids: Vec<i64>,
        flagged: bool,
    },
    SetPinned {
        ids: Vec<i64>,
        pinned: bool,
    },
    SetTag {
        ids: Vec<i64>,
        tag_id: i64,
        enabled: bool,
    },
    Move {
        ids: Vec<i64>,
        folder: String,
    },
    Restore {
        ids: Vec<i64>,
    },
    CreateFolder {
        name: String,
        #[serde(default)]
        parent: String,
    },
    RenameFolder {
        folder_id: i64,
        name: String,
    },
    DeleteFolder {
        folder_id: i64,
    },
    MarkFolderRead {
        folder_id: i64,
    },
}

#[derive(Debug, Serialize)]
pub struct LocalMailCapability {
    pub allowed: bool,
    pub reason: Option<String>,
}

#[derive(Debug, Default, Serialize)]
pub struct LocalMailResult {
    pub changed: usize,
    pub folder_id: Option<i64>,
}

struct Write {
    sql: &'static str,
    args: Vec<Value>,
    expected: usize,
}

impl Write {
    fn one(sql: &'static str, args: Vec<Value>) -> Self {
        Self {
            sql,
            args,
            expected: 1,
        }
    }

    fn check(&self, db: &Connection) -> Result<()> {
        // SQLite's compiled program distinguishes applicable triggers from column-specific
        // triggers unrelated to this edit. Never disable triggers to make a write succeed.
        let mut stmt = db.prepare(&format!("EXPLAIN {}", self.sql))?;
        let mut rows = stmt.query(params_from_iter(&self.args))?;
        while let Some(row) = rows.next()? {
            let opcode = row.get_ref(1)?.as_str().unwrap_or_default();
            if matches!(
                opcode,
                "Program" | "VUpdate" | "VCreate" | "VDestroy" | "VRename"
            ) {
                return Err(StoreError::Invalid(UNSAFE_WRITE));
            }
        }
        Ok(())
    }
}

impl Workspace {
    pub fn open_for_local_mail(path: &Path) -> Result<Self> {
        Self::connect(path, true)
    }

    /// Advisory only. Delivery must call `apply_local_mail`, which rechecks under a write lock.
    pub fn local_mail_capability(&self, action: &LocalMailAction) -> LocalMailCapability {
        let result = (|| -> Result<()> {
            let tx = self.0.unchecked_transaction()?;
            checked_writes(&tx, action)?;
            tx.rollback()?;
            Ok(())
        })();
        LocalMailCapability {
            allowed: result.is_ok(),
            reason: result.err().map(|err| err.to_string()),
        }
    }

    pub fn apply_local_mail(&mut self, action: &LocalMailAction) -> Result<LocalMailResult> {
        self.apply_local_mail_progress(action, |_| {})
    }
    pub fn apply_local_mail_progress(
        &mut self,
        action: &LocalMailAction,
        mut progress: impl FnMut(usize),
    ) -> Result<LocalMailResult> {
        let tx = self
            .0
            .transaction_with_behavior(TransactionBehavior::Immediate)?;
        let writes = checked_writes(&tx, action)?;
        let mut result = LocalMailResult::default();
        for write in writes {
            let changed = tx.execute(write.sql, params_from_iter(&write.args))?;
            if changed != write.expected {
                return Err(StoreError::Invalid(
                    "The selection changed; no local changes were made.",
                ));
            }
            result.changed += changed;
            progress(result.changed);
            if matches!(action, LocalMailAction::CreateFolder { .. }) {
                result.folder_id = Some(tx.last_insert_rowid());
            }
        }
        tx.commit()?;
        Ok(result)
    }
}

fn checked_writes(db: &Connection, action: &LocalMailAction) -> Result<Vec<Write>> {
    use LocalMailAction::*;
    let mut tables = vec!["messages", "local_folders", "provider_jobs", "settings"];
    match action {
        SetTag { .. } => tables.push("tag_catalog"),
        CreateFolder { .. } | RenameFolder { .. } | DeleteFolder { .. } => tables.push("accounts"),
        _ => (),
    }
    if matches!(action, DeleteFolder { .. }) {
        tables.push("mail_rules");
    }
    for table in tables {
        if !exists(
            db,
            "SELECT EXISTS(SELECT 1 FROM pragma_table_list(?1) WHERE schema='main' AND type='table')",
            [table],
        )? {
            return Err(StoreError::Invalid(
                "This workspace does not support the requested local mail operation.",
            ));
        }
    }
    let writes = plan(db, action)?;
    let mut checked = BTreeSet::new();
    for write in &writes {
        if checked.insert(write.sql) {
            write.check(db)?;
        }
    }
    Ok(writes)
}

fn exists<P: rusqlite::Params>(db: &Connection, sql: &str, args: P) -> Result<bool> {
    Ok(db.query_row(sql, args, |row| row.get(0))?)
}

fn local_id(key: &str) -> Option<i64> {
    let digits = key.strip_prefix("local-")?;
    let id = digits.parse::<i64>().ok()?;
    (id > 0 && digits == id.to_string()).then_some(id)
}

fn folder_key(id: i64) -> String {
    format!("local-{id}")
}

fn independent_folder(db: &Connection, mut id: i64) -> Result<(String, String, usize)> {
    let mut leaf = None;
    let mut seen = BTreeSet::new();
    loop {
        if id <= 0 || !seen.insert(id) || seen.len() > 32 {
            return Err(StoreError::Invalid(FOLDER_CONNECTED));
        }
        let (name, parent): (String, String) = db
            .query_row(
                "SELECT name,parent FROM main.local_folders WHERE id=?1",
                [id],
                |r| Ok((r.get(0)?, r.get(1)?)),
            )
            .optional()?
            .ok_or(StoreError::Invalid(FOLDER_MISSING))?;
        if exists(db, "SELECT EXISTS(SELECT 1 FROM main.settings WHERE key GLOB 'provider_folder:*:'||?1)
               OR EXISTS(SELECT 1 FROM main.provider_jobs WHERE resource_type='folder' AND resource_id=?1)", [id])?
            || exists(db, &format!("SELECT EXISTS(SELECT 1 FROM main.messages WHERE (folder=?1 OR restore_folder=?1) AND {CONNECTED_ROW})"), [folder_key(id)])?
        {
            return Err(StoreError::Invalid(FOLDER_CONNECTED));
        }
        if leaf.is_none() {
            leaf = Some((name, parent.clone()));
        }
        if parent.is_empty() {
            let (name, parent) = leaf.unwrap();
            return Ok((name, parent, seen.len()));
        }
        id = local_id(&parent).ok_or(StoreError::Invalid(FOLDER_CONNECTED))?;
    }
}

fn check_destination(db: &Connection, key: &str, restoring: bool) -> Result<()> {
    if matches!(key, "inbox" | "archive" | "trash") && !(restoring && key == "trash")
        || restoring && matches!(key, "sent" | "drafts")
    {
        return Ok(());
    }
    let id = local_id(key).ok_or(StoreError::Invalid(FOLDER_CONNECTED))?;
    independent_folder(db, id)?;
    Ok(())
}

struct Message {
    id: i64,
    folder: String,
    restore_folder: String,
}

fn local_messages(db: &Connection, ids: &[i64]) -> Result<Vec<Message>> {
    if ids.is_empty() || ids.len() > 500 || ids.iter().any(|id| *id <= 0) {
        return Err(StoreError::Invalid(
            "Select between 1 and 500 valid messages.",
        ));
    }
    let sql =
        format!("SELECT folder,restore_folder,{CONNECTED_ROW} FROM main.messages WHERE id=?1");
    let mut stmt = db.prepare(&sql)?;
    let mut folders = BTreeSet::new();
    let mut messages = Vec::new();
    for id in ids.iter().copied().collect::<BTreeSet<_>>() {
        let (folder, restore_folder, connected): (String, String, bool) = stmt
            .query_row([id], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)))
            .optional()?
            .ok_or(StoreError::Invalid("A selected message no longer exists."))?;
        if connected {
            return Err(StoreError::Invalid(CONNECTED));
        }
        if folders.insert(folder.clone()) {
            check_destination(db, &folder, folder != "trash")?;
        }
        messages.push(Message {
            id,
            folder,
            restore_folder,
        });
    }
    Ok(messages)
}

fn folder_name(name: &str) -> Result<&str> {
    let name = name.trim();
    if name.is_empty() || name.chars().count() > 80 || name.chars().any(char::is_control) {
        return Err(StoreError::Invalid(
            "Enter a valid folder name (1 to 80 characters).",
        ));
    }
    Ok(name)
}

fn ensure_folder_structure_local(db: &Connection) -> Result<()> {
    // The existing Outlook workflow provisions workspace folders in every connected mailbox.
    if exists(
        db,
        "SELECT EXISTS(SELECT 1 FROM main.accounts WHERE provider IS NOT 'imap')",
        [],
    )? {
        return Err(StoreError::Invalid(FOLDER_CONNECTED));
    }
    Ok(())
}

fn unique_name(db: &Connection, name: &str, parent: &str, except: i64) -> Result<()> {
    if exists(
        db,
        "SELECT EXISTS(SELECT 1 FROM main.local_folders WHERE parent=?1 AND name=?2 COLLATE NOCASE AND id<>?3)",
        params![parent, name, except],
    )? {
        return Err(StoreError::Invalid(
            "A folder in this location already has that name.",
        ));
    }
    Ok(())
}

fn plan(db: &Connection, action: &LocalMailAction) -> Result<Vec<Write>> {
    use LocalMailAction::*;
    let mut out = Vec::new();
    match action {
        SetRead { ids, read: value }
        | SetStarred {
            ids,
            starred: value,
        }
        | SetFlagged {
            ids,
            flagged: value,
        } => {
            let (column, sql, desired) = match action {
                SetRead { .. } => (
                    "unread",
                    "UPDATE main.messages SET unread=?1 WHERE id=?2",
                    !*value,
                ),
                SetStarred { .. } => (
                    "starred",
                    "UPDATE main.messages SET starred=?1 WHERE id=?2",
                    *value,
                ),
                SetFlagged { .. } => (
                    "flagged",
                    "UPDATE main.messages SET flagged=?1 WHERE id=?2",
                    *value,
                ),
                _ => unreachable!(),
            };
            let desired = i64::from(desired);
            let mut stmt =
                db.prepare(&format!("SELECT {column} FROM main.messages WHERE id=?1"))?;
            for message in local_messages(db, ids)? {
                if stmt.query_row([message.id], |r| r.get::<_, i64>(0))? != desired {
                    out.push(Write::one(sql, vec![desired.into(), message.id.into()]));
                }
            }
        }
        SetPinned { ids, pinned } => {
            let messages = local_messages(db, ids)?;
            crate::ensure_message_pin_status(db)?;
            for message in messages {
                let current = exists(
                    db,
                    "SELECT EXISTS(SELECT 1 FROM main.message_pin_status WHERE message_id=?1 AND pinned=1)",
                    [message.id],
                )?;
                if current != *pinned {
                    out.push(Write::one(
                        "INSERT INTO main.message_pin_status(message_id,pinned) VALUES (?1,?2)
                         ON CONFLICT(message_id) DO UPDATE SET pinned=excluded.pinned",
                        vec![message.id.into(), i64::from(*pinned).into()],
                    ));
                }
            }
        }
        SetTag {
            ids,
            tag_id,
            enabled,
        } => {
            let (name, key): (String, String) = db
                .query_row(
                    "SELECT name,key FROM main.tag_catalog WHERE id=?1",
                    [tag_id],
                    |r| Ok((r.get(0)?, r.get(1)?)),
                )
                .optional()?
                .ok_or(StoreError::Invalid("This tag no longer exists."))?;
            if name.is_empty()
                || name.trim() != name
                || name.chars().count() > 32
                || name.contains(',')
                || name.chars().any(char::is_control)
                || name.as_str().case_fold().collect::<String>() != key
            {
                return Err(StoreError::Invalid("This tag is not valid."));
            }
            let mut stmt = db.prepare("SELECT tags FROM main.messages WHERE id=?1")?;
            for message in local_messages(db, ids)? {
                let raw: String = stmt.query_row([message.id], |r| r.get(0))?;
                let mut tags: Vec<String> = serde_json::from_str(&raw)
                    .map_err(|_| StoreError::Invalid("A selected message has invalid tag data."))?;
                let present = |tag: &String| tag.as_str().case_fold().eq(key.chars());
                if tags.iter().any(present) == *enabled {
                    continue;
                }
                if *enabled {
                    if tags.len() >= 12 {
                        return Err(StoreError::Invalid("A message can have at most 12 tags."));
                    }
                    tags.push(name.clone());
                } else {
                    tags.retain(|tag| !present(tag));
                }
                let json = serde_json::to_string(&tags)
                    .map_err(|_| StoreError::Invalid("Could not encode the selected tags."))?;
                out.push(Write::one(
                    "UPDATE main.messages SET tags=?1 WHERE id=?2",
                    vec![json.into(), message.id.into()],
                ));
            }
        }
        Move { ids, folder } => {
            check_destination(db, folder, false)?;
            for message in local_messages(db, ids)? {
                if message.folder == *folder {
                    continue;
                }
                if message.folder == "trash" || (message.folder == "drafts" && folder != "trash") {
                    return Err(StoreError::Invalid(
                        "Restore messages before moving them out of Trash; drafts can only move to Trash.",
                    ));
                }
                let id = message.id.into();
                out.push(if folder == "trash" {
                    Write::one("UPDATE main.messages SET folder='trash',restore_folder=folder,local_folder_override=1 WHERE id=?1", vec![id])
                } else {
                    Write::one("UPDATE main.messages SET folder=?1,local_folder_override=1 WHERE id=?2", vec![folder.clone().into(), id])
                });
            }
        }
        Restore { ids } => {
            for message in local_messages(db, ids)? {
                if message.folder != "trash" {
                    return Err(StoreError::Invalid("Select only local messages in Trash."));
                }
                check_destination(db, &message.restore_folder, true)?;
                out.push(Write::one("UPDATE main.messages SET folder=restore_folder,local_folder_override=1 WHERE id=?1", vec![message.id.into()]));
            }
        }
        CreateFolder { name, parent } => {
            ensure_folder_structure_local(db)?;
            let name = folder_name(name)?;
            if !parent.is_empty() {
                let id = local_id(parent).ok_or(StoreError::Invalid(FOLDER_CONNECTED))?;
                let (_, _, depth) = independent_folder(db, id)?;
                if depth >= 32 {
                    return Err(StoreError::Invalid("The folder hierarchy is too deep."));
                }
            }
            unique_name(db, name, parent, 0)?;
            out.push(Write::one("INSERT INTO main.local_folders(name,parent,position) VALUES (?1,?2,(SELECT COALESCE(MAX(position),-1)+1 FROM main.local_folders))", vec![name.to_owned().into(), parent.clone().into()]));
        }
        RenameFolder { folder_id, name } => {
            ensure_folder_structure_local(db)?;
            let name = folder_name(name)?;
            let (previous, parent, _) = independent_folder(db, *folder_id)?;
            if previous != name {
                unique_name(db, name, &parent, *folder_id)?;
                let mut stmt = db.prepare("WITH RECURSIVE branch(id) AS (SELECT id FROM main.local_folders WHERE parent='local-'||?1 UNION SELECT f.id FROM main.local_folders f JOIN branch b ON f.parent='local-'||b.id) SELECT id FROM branch")?;
                let mut rows = stmt.query([folder_id])?;
                while let Some(row) = rows.next()? {
                    independent_folder(db, row.get(0)?)?;
                }
                out.push(Write::one(
                    "UPDATE main.local_folders SET name=?1 WHERE id=?2",
                    vec![name.to_owned().into(), (*folder_id).into()],
                ));
            }
        }
        DeleteFolder { folder_id } => {
            ensure_folder_structure_local(db)?;
            independent_folder(db, *folder_id)?;
            let key = folder_key(*folder_id);
            if exists(db, "SELECT EXISTS(SELECT 1 FROM main.local_folders WHERE parent=?1)
                OR EXISTS(SELECT 1 FROM main.messages WHERE folder=?1 OR restore_folder=?1)
                OR EXISTS(SELECT 1 FROM main.mail_rules r,json_tree(r.config) j WHERE j.value=?1)
                OR EXISTS(SELECT 1 FROM main.settings s,json_tree(s.value) j WHERE s.key='pinned_folders' AND j.value=?1)", [&key])? {
                return Err(StoreError::Invalid("This folder is not empty or is still in use."));
            }
            out.push(Write::one(
                "DELETE FROM main.local_folders WHERE id=?1",
                vec![(*folder_id).into()],
            ));
        }
        MarkFolderRead { folder_id } => {
            independent_folder(db, *folder_id)?;
            let key = folder_key(*folder_id);
            let count = db.query_row(
                "SELECT count(*) FROM main.messages WHERE folder=?1 AND unread=1",
                [&key],
                |r| r.get::<_, i64>(0),
            )?;
            let expected = usize::try_from(count)
                .map_err(|_| StoreError::Invalid("The folder is too large to mark read."))?;
            if expected != 0 {
                out.push(Write {
                    sql: "UPDATE main.messages SET unread=0 WHERE folder=?1 AND unread=1",
                    args: vec![key.into()],
                    expected,
                });
            }
        }
    }
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::{LocalMailAction::*, *};

    fn workspace() -> Workspace {
        let db = Connection::open_in_memory().unwrap();
        seed(&db);
        Workspace(db)
    }

    fn seed(db: &Connection) {
        db.pragma_update(None, "user_version", crate::SCHEMA)
            .unwrap();
        db.execute_batch(
            "PRAGMA foreign_keys=ON;
             PRAGMA trusted_schema=OFF;
             CREATE TABLE accounts(id INTEGER PRIMARY KEY,provider TEXT NOT NULL);
             CREATE TABLE settings(key TEXT PRIMARY KEY,value TEXT NOT NULL);
             CREATE TABLE provider_jobs(resource_type TEXT,resource_id INTEGER);
             CREATE TABLE mail_rules(config TEXT);
             CREATE TABLE tag_catalog(id INTEGER PRIMARY KEY,name TEXT,key TEXT);
             CREATE TABLE local_folders(id INTEGER PRIMARY KEY AUTOINCREMENT,name TEXT,parent TEXT,position INTEGER);
             CREATE TABLE messages(id INTEGER PRIMARY KEY,folder TEXT NOT NULL DEFAULT 'inbox',
                unread INTEGER NOT NULL DEFAULT 1,starred INTEGER NOT NULL DEFAULT 0,
                flagged INTEGER NOT NULL DEFAULT 0,
                tags TEXT NOT NULL DEFAULT '[]',account_id INTEGER,remote_key TEXT,remote_folder_id INTEGER,
                local_destination_id INTEGER,restore_destination_id INTEGER,local_folder_override INTEGER DEFAULT 0,
                restore_folder TEXT NOT NULL DEFAULT 'inbox',sender TEXT,subject TEXT,body TEXT);
             CREATE TRIGGER message_collections_update AFTER UPDATE OF sender,subject ON messages BEGIN
                SELECT inkwell_sender_key(NEW.sender);
             END;
             CREATE TRIGGER mail_analysis_content AFTER UPDATE OF body,subject,sender ON messages BEGIN
                SELECT inkwell_search_key(NEW.body);
             END;
             INSERT INTO messages(id) VALUES (1),(2);
             INSERT INTO tag_catalog VALUES(1,'Work','work');",
        ).unwrap();
    }

    #[test]
    fn flag_favorite_and_pin_are_independent_and_reject_connected_selections() {
        let mut db = workspace();
        db.0.execute(
            "UPDATE messages SET account_id=5,remote_key='5:graph:remote' WHERE id=2",
            [],
        )
        .unwrap();
        let annotation = |action: &str, field: &str, ids: &[i64], enabled| {
            let mut payload = serde_json::json!({"action":action,"ids":ids});
            payload[field] = serde_json::Value::Bool(enabled);
            serde_json::from_value::<LocalMailAction>(payload).unwrap()
        };
        for (action, field) in [("set_flagged", "flagged"), ("set_pinned", "pinned")] {
            let mixed = annotation(action, field, &[1, 2], true);
            assert!(!db.local_mail_capability(&mixed).allowed);
            assert!(db.apply_local_mail(&mixed).is_err());
        }
        assert!(
            !exists(
                &db.0,
                "SELECT EXISTS(SELECT 1 FROM main.sqlite_schema WHERE name='message_pin_status')",
                []
            )
            .unwrap()
        );
        let pin = annotation("set_pinned", "pinned", &[1], true);
        assert!(db.local_mail_capability(&pin).allowed);
        assert!(
            !exists(
                &db.0,
                "SELECT EXISTS(SELECT 1 FROM main.sqlite_schema WHERE name='message_pin_status')",
                []
            )
            .unwrap()
        );
        assert_eq!(db.apply_local_mail(&pin).unwrap().changed, 1);
        assert_eq!(db.apply_local_mail(&pin).unwrap().changed, 0);
        assert_eq!(
            db.apply_local_mail(&annotation("set_flagged", "flagged", &[1], true))
                .unwrap()
                .changed,
            1
        );
        assert_eq!(
            text(
                &db,
                "SELECT m.flagged||':'||m.starred||':'||p.pinned FROM messages m JOIN message_pin_status p ON p.message_id=m.id WHERE m.id=1"
            ),
            "1:0:1"
        );
        assert_eq!(
            db.apply_local_mail(&annotation("set_pinned", "pinned", &[1], false))
                .unwrap()
                .changed,
            1
        );
        assert_eq!(
            text(
                &db,
                "SELECT m.flagged||':'||m.starred||':'||p.pinned FROM messages m JOIN message_pin_status p ON p.message_id=m.id WHERE m.id=1"
            ),
            "1:0:0"
        );
    }

    #[test]
    fn menu_payload_uses_production_opener_and_persists_only_local_changes() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("inkwell.db");
        assert!(matches!(
            Workspace::open_for_local_mail(&path),
            Err(StoreError::Missing)
        ));
        assert!(!path.exists());
        let raw = Connection::open(&path).unwrap();
        seed(&raw);
        raw.execute_batch("PRAGMA journal_mode=WAL; UPDATE messages SET account_id=5,remote_key='5:graph:abc' WHERE id=2;").unwrap();

        let mut db = Workspace::open_for_local_mail(&path).unwrap();
        let from_menu = |json: &str| serde_json::from_str::<LocalMailAction>(json).unwrap();
        let requested = from_menu(r#"{"action":"set_read","ids":[1,2],"read":true}"#);
        assert!(!db.local_mail_capability(&requested).allowed);
        assert!(db.apply_local_mail(&requested).is_err());
        let local = from_menu(r#"{"action":"set_read","ids":[1],"read":true}"#);
        assert!(db.local_mail_capability(&local).allowed);
        let response = db.apply_local_mail(&local).unwrap();
        assert_eq!(
            serde_json::to_value(response).unwrap(),
            serde_json::json!({"changed":1,"folder_id":null})
        );
        drop(db);

        let read_back = Workspace::open(&path).unwrap();
        assert_eq!(
            text(
                &read_back,
                "SELECT group_concat(unread) FROM (SELECT unread FROM messages ORDER BY id)"
            ),
            "0,1"
        );
        assert_eq!(
            text(
                &read_back,
                "SELECT CAST(count(*) AS TEXT) FROM provider_jobs"
            ),
            "0"
        );
    }

    fn text(db: &Workspace, sql: &str) -> String {
        db.0.query_row(sql, [], |r| r.get(0)).unwrap()
    }

    #[test]
    fn local_actions_round_trip_without_touching_connected_mail() {
        let mut db = workspace();
        let folder = db
            .apply_local_mail(&CreateFolder {
                name: " Notes ".into(),
                parent: "".into(),
            })
            .unwrap()
            .folder_id
            .unwrap();
        let key = folder_key(folder);
        db.apply_local_mail(&RenameFolder {
            folder_id: folder,
            name: "Records".into(),
        })
        .unwrap();
        assert_eq!(text(&db, "SELECT name FROM local_folders"), "Records");
        db.0.execute_batch("INSERT INTO accounts VALUES (9,'microsoft'); UPDATE messages SET account_id=9 WHERE id=2").unwrap();
        assert_eq!(
            db.apply_local_mail(&SetRead {
                ids: vec![1, 1],
                read: true
            })
            .unwrap()
            .changed,
            1
        );
        db.apply_local_mail(&SetStarred {
            ids: vec![1],
            starred: true,
        })
        .unwrap();
        db.apply_local_mail(&SetTag {
            ids: vec![1],
            tag_id: 1,
            enabled: true,
        })
        .unwrap();
        assert_eq!(
            text(&db, "SELECT tags FROM messages WHERE id=1"),
            r#"["Work"]"#
        );
        db.apply_local_mail(&SetTag {
            ids: vec![1],
            tag_id: 1,
            enabled: false,
        })
        .unwrap();
        for dest in ["archive", &key, "trash"] {
            db.apply_local_mail(&Move {
                ids: vec![1],
                folder: dest.into(),
            })
            .unwrap();
        }
        assert_eq!(
            text(&db, "SELECT restore_folder FROM messages WHERE id=1"),
            key
        );
        db.apply_local_mail(&Restore { ids: vec![1] }).unwrap();
        assert_eq!(text(&db, "SELECT folder FROM messages WHERE id=1"), key);
        db.apply_local_mail(&SetRead {
            ids: vec![1],
            read: false,
        })
        .unwrap();
        assert_eq!(
            db.apply_local_mail(&MarkFolderRead { folder_id: folder })
                .unwrap()
                .changed,
            1
        );
        assert_eq!(
            text(
                &db,
                "SELECT unread||':'||starred||':'||tags FROM messages WHERE id=1"
            ),
            "0:1:[]"
        );
        assert_eq!(
            text(&db, "SELECT unread||':'||folder FROM messages WHERE id=2"),
            "1:inbox"
        );
        assert!(
            !db.local_mail_capability(&DeleteFolder { folder_id: folder })
                .allowed
        );
    }

    #[test]
    fn mixed_and_stale_selections_never_write() {
        for assignment in [
            "account_id=9",
            "remote_key='orphan'",
            "remote_folder_id=9",
            "local_destination_id=9",
            "restore_destination_id=9",
            "restore_folder='remote:9'",
            "folder='remote'",
        ] {
            let mut db = workspace();
            let action = SetRead {
                ids: vec![1, 2],
                read: true,
            };
            assert!(db.local_mail_capability(&action).allowed);
            db.0.execute_batch(&format!("UPDATE messages SET {assignment} WHERE id=2"))
                .unwrap();
            assert!(!db.local_mail_capability(&action).allowed);
            assert!(db.apply_local_mail(&action).is_err());
            assert_eq!(
                text(&db, "SELECT group_concat(unread) FROM messages"),
                "1,1"
            );
        }
        let mut db = workspace();
        db.0.execute_batch("INSERT INTO provider_jobs VALUES('mail',2)")
            .unwrap();
        for ids in [vec![1, 2], vec![1, 99], vec![0], vec![]] {
            assert!(
                db.apply_local_mail(&SetStarred { ids, starred: true })
                    .is_err()
            );
        }
        assert_eq!(
            text(&db, "SELECT group_concat(starred) FROM messages"),
            "0,0"
        );
    }

    #[test]
    fn trigger_and_foreign_key_side_effects_fail_closed() {
        let mut db = workspace();
        let action = SetRead {
            ids: vec![1],
            read: true,
        };
        assert!(db.local_mail_capability(&action).allowed);
        db.0.execute_batch(
            "UPDATE messages SET account_id=4 WHERE id=2;
            CREATE TRIGGER propagate AFTER UPDATE OF unread ON messages WHEN NEW.id=1 BEGIN
                UPDATE messages SET unread=0 WHERE id=2;
            END;",
        )
        .unwrap();
        assert!(!db.local_mail_capability(&action).allowed);
        assert!(db.apply_local_mail(&action).is_err());
        assert_eq!(
            text(&db, "SELECT group_concat(unread) FROM messages"),
            "1,1"
        );
        db.0.execute_batch("DROP TRIGGER propagate; INSERT INTO local_folders VALUES(1,'Empty','',0);
             CREATE TABLE opaque_dependency(folder_id INTEGER REFERENCES local_folders(id) ON DELETE CASCADE);
             INSERT INTO opaque_dependency VALUES(1);").unwrap();
        let action = DeleteFolder { folder_id: 1 };
        assert!(!db.local_mail_capability(&action).allowed);
        assert!(db.apply_local_mail(&action).is_err());
        assert_eq!(
            text(&db, "SELECT CAST(folder_id AS TEXT) FROM opaque_dependency"),
            "1"
        );
    }

    #[test]
    fn folder_structure_connections_and_references_are_blocked() {
        let mut db = workspace();
        db.0.execute_batch(
            "INSERT INTO local_folders VALUES(1,'Root','',0),(2,'Child','local-1',1),
            (3,'Remote','remote:4',2),(4,'Cycle','local-4',3),(5,'Empty','',4);
            INSERT INTO settings VALUES('provider_folder:77:2','counterpart');",
        )
        .unwrap();
        for action in [
            RenameFolder {
                folder_id: 1,
                name: "Changed".into(),
            },
            DeleteFolder { folder_id: 1 },
            MarkFolderRead { folder_id: 2 },
            MarkFolderRead { folder_id: 3 },
            MarkFolderRead { folder_id: 4 },
            Move {
                ids: vec![1],
                folder: "local-2".into(),
            },
            Move {
                ids: vec![1],
                folder: "remote:4".into(),
            },
        ] {
            assert!(!db.local_mail_capability(&action).allowed, "{action:?}");
            assert!(db.apply_local_mail(&action).is_err(), "{action:?}");
        }
        db.0.execute_batch("INSERT INTO mail_rules VALUES('{\"actions\":[{\"type\":\"move\",\"value\":\"local-5\"}]}')").unwrap();
        let delete = DeleteFolder { folder_id: 5 };
        assert!(db.apply_local_mail(&delete).is_err());
        db.0.execute_batch("DELETE FROM mail_rules; INSERT INTO provider_jobs VALUES('folder',5)")
            .unwrap();
        assert!(db.apply_local_mail(&delete).is_err());
        db.0.execute_batch("DELETE FROM provider_jobs; UPDATE messages SET folder='local-5',remote_key='orphan' WHERE id=1").unwrap();
        assert!(
            db.apply_local_mail(&MarkFolderRead { folder_id: 5 })
                .is_err()
        );
        assert!(db.apply_local_mail(&delete).is_err());
        db.0.execute_batch("UPDATE messages SET folder='trash',remote_key=NULL,restore_folder='local-5' WHERE id=1").unwrap();
        assert!(db.apply_local_mail(&delete).is_err());
        db.0.execute_batch("UPDATE messages SET restore_folder='inbox' WHERE id=1")
            .unwrap();
        assert_eq!(db.apply_local_mail(&delete).unwrap().changed, 1);
        db.0.execute_batch("INSERT INTO accounts VALUES(1,'microsoft')")
            .unwrap();
        assert!(
            db.apply_local_mail(&CreateFolder {
                name: "Connected".into(),
                parent: "".into()
            })
            .is_err()
        );
    }

    #[test]
    fn database_error_rolls_back_an_earlier_write() {
        let mut db = workspace();
        db.0.execute_batch(
            "CREATE UNIQUE INDEX reject_duplicate_stars ON messages(starred) WHERE starred=1",
        )
        .unwrap();
        let action = SetStarred {
            ids: vec![1, 2],
            starred: true,
        };
        assert!(db.local_mail_capability(&action).allowed);
        assert!(db.apply_local_mail(&action).is_err());
        assert_eq!(
            text(&db, "SELECT group_concat(starred) FROM messages"),
            "0,0"
        );
    }
}
