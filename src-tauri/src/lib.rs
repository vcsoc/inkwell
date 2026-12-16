use rusqlite::{Connection, OpenFlags, Result, Row, params_from_iter, types::Value};
use serde::Serialize;
use std::{
    path::{Path, PathBuf},
    time::Duration,
};

pub mod calendar;
mod calendar_recurrence;
pub mod contacts;
pub mod drafts;
pub mod mail_local_actions;
mod search;
pub mod vault;

pub const SCHEMA: i64 = 22;
pub const PAGE_SIZE: u32 = 50;
pub const OUTLOOK_FAVORITE_CATEGORY: &str = "Inkwell Favorite";
pub const OUTLOOK_PIN_CATEGORY: &str = "Inkwell Pinned";

/// Optional cache extension for v22 workspaces. A missing pin row is unpinned.
pub fn ensure_message_pin_status(db: &Connection) -> Result<()> {
    db.execute_batch(
        "CREATE TABLE IF NOT EXISTS main.message_pin_status (
            message_id INTEGER PRIMARY KEY REFERENCES messages(id) ON DELETE CASCADE,
            pinned INTEGER NOT NULL CHECK(pinned IN (0,1))
        )",
    )
}

const REMOTE_DESTINATION: &str = "CASE WHEN local_folder_override=1 AND folder NOT LIKE 'local-%' THEN local_destination_id ELSE remote_folder_id END";
const REMOTE_VIEW_ROWS: &str =
    "(folder IN ('inbox','remote') OR (folder LIKE 'local-%' AND remote_folder_id IS NOT NULL))";
const FOLDER_LIST: &str = "
    SELECT 'inbox' AS key, 'Inbox' AS label, NULL AS account, 'inbox' AS well_known,
           NULL AS remote_id, 0 AS position, NULL AS parent
    UNION ALL SELECT 'starred', 'Starred', NULL, NULL, NULL, 1, NULL
    UNION ALL SELECT 'sent', 'Sent', NULL, 'sentitems', NULL, 2, NULL
    UNION ALL SELECT 'drafts', 'Drafts', NULL, 'drafts', NULL, 3, NULL
    UNION ALL SELECT 'archive', 'Archive', NULL, 'archive', NULL, 4, NULL
    UNION ALL SELECT 'trash', 'Trash', NULL, 'deleteditems', NULL, 5, NULL
    UNION ALL SELECT 'local-'||id, name, 'Local folders', NULL, NULL, 6, CASE WHEN parent LIKE 'local-%' THEN parent END FROM local_folders
    UNION ALL SELECT 'remote:'||f.id, f.path, a.email, f.well_known, f.id, 7, NULL
      FROM remote_folders f JOIN accounts a ON f.account_id=a.id";
const FOLDER_ORDER: &str = "position, account COLLATE NOCASE, label COLLATE NOCASE, key";

#[derive(Debug)]
pub enum StoreError {
    Missing,
    Unsupported(i64),
    Invalid(&'static str),
    Conflict,
    Query(rusqlite::Error),
}
impl From<rusqlite::Error> for StoreError {
    fn from(value: rusqlite::Error) -> Self {
        Self::Query(value)
    }
}
impl std::fmt::Display for StoreError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Missing => write!(
                f,
                "No existing inkwell.db was found. Set INKWELL_DATA_DIR to its workspace folder."
            ),
            Self::Unsupported(version) => write!(
                f,
                "This preview reads schema {SCHEMA}; the workspace is schema {version}. No migration was performed."
            ),
            Self::Query(rusqlite::Error::SqliteFailure(error, _))
                if matches!(
                    error.code,
                    rusqlite::ErrorCode::DatabaseBusy | rusqlite::ErrorCode::DatabaseLocked
                ) =>
            {
                write!(f, "The workspace is busy. Try again shortly.")
            }
            Self::Invalid(error) => f.write_str(error),
            Self::Conflict => {
                f.write_str("This contact changed elsewhere. Refresh before editing it again.")
            }
            Self::Query(_) => f.write_str("Could not complete the workspace operation."),
        }
    }
}

pub fn workspace_database() -> Option<PathBuf> {
    let directory = std::env::var_os("INKWELL_DATA_DIR")
        .filter(|s| !s.is_empty())
        .map(PathBuf::from)
        .or_else(|| dirs::home_dir().map(|home| home.join(".inkwell")))?;
    Some(directory.join("inkwell.db"))
}

pub struct Workspace(Connection);

#[derive(serde::Serialize)]
pub struct WorkspaceHit {
    pub title: String,
    pub detail: String,
    pub target: String,
}
#[derive(serde::Serialize)]
pub struct WorkspaceResults {
    pub contacts: Vec<WorkspaceHit>,
    pub events: Vec<WorkspaceHit>,
    pub folders: Vec<WorkspaceHit>,
}

impl Workspace {
    pub fn workspace_results(&self, query: &str) -> Result<WorkspaceResults> {
        let query: String = query.trim().chars().take(200).collect();
        let pattern = format!(
            "%{}%",
            query
                .replace('\\', "\\\\")
                .replace('%', "\\%")
                .replace('_', "\\_")
        );
        let hit = |r: &Row<'_>| {
            Ok(WorkspaceHit {
                title: r.get(0)?,
                detail: r.get(1)?,
                target: r.get(2)?,
            })
        };
        if query.is_empty() {
            return Ok(WorkspaceResults {
                contacts: vec![],
                events: vec![],
                folders: vec![],
            });
        }
        let contacts = self.collect("SELECT name,email,CAST(id AS TEXT) FROM contacts WHERE name LIKE ?1 ESCAPE '\\' OR email LIKE ?1 ESCAPE '\\' OR company LIKE ?1 ESCAPE '\\' OR notes LIKE ?1 ESCAPE '\\' ORDER BY name COLLATE NOCASE,id LIMIT 25", [&pattern], hit)?;
        let has_personal: bool = self.0.query_row(
            "SELECT EXISTS(SELECT 1 FROM sqlite_schema WHERE type='table' AND name='preview_personal_events')", [], |r| r.get(0),
        )?;
        let matches = "(title LIKE ?1 ESCAPE '\\' OR location LIKE ?1 ESCAPE '\\' OR notes LIKE ?1 ESCAPE '\\')";
        let mut event_query = format!(
            "SELECT title,location,start,id FROM events WHERE (provider_calendar_id IS NULL OR EXISTS (SELECT 1 FROM outlook_calendars WHERE id=events.provider_calendar_id AND selected=1 AND removed=0)) AND {matches}"
        );
        if has_personal {
            event_query.push_str(&format!(" UNION ALL SELECT title,location,start,-id FROM preview_personal_events WHERE {matches}"));
        }
        let events = self.collect(&format!("SELECT title,location,substr(start,1,10) FROM ({event_query}) ORDER BY start DESC,id DESC LIMIT 25"), [&pattern], hit)?;
        let key = query.to_lowercase();
        let folders = self
            .collect(
                &format!("SELECT label, account, key FROM ({FOLDER_LIST}) ORDER BY {FOLDER_ORDER}"),
                [],
                |r| {
                    Ok(WorkspaceHit {
                        title: r.get(0)?,
                        detail: r.get::<_, Option<String>>(1)?.unwrap_or_default(),
                        target: r.get(2)?,
                    })
                },
            )?
            .into_iter()
            .filter(|f| f.title.to_lowercase().contains(&key))
            .take(25)
            .collect();
        Ok(WorkspaceResults {
            contacts,
            events,
            folders,
        })
    }
}

#[derive(Default, serde::Deserialize)]
#[serde(default)]
pub struct MailFilters {
    pub unread: bool,
    pub starred: bool,
    pub from: Option<String>,
    pub to: Option<String>,
    pub oldest: bool,
    pub threaded: bool,
    pub grouping: Option<String>,
    pub thread: Option<String>,
}
impl MailFilters {
    pub fn valid(&self) -> bool {
        let valid = |date: &Option<String>| {
            date.as_ref().is_none_or(|value| {
                value.len() == 10 && chrono::NaiveDate::parse_from_str(value, "%Y-%m-%d").is_ok()
            })
        };
        valid(&self.from)
            && valid(&self.to)
            && !matches!((&self.from,&self.to),(Some(a),Some(b)) if a>b)
    }
}

#[derive(Serialize)]
pub struct Folder {
    pub key: String,
    pub label: String,
    pub account: Option<String>,
    pub unread: u64,
    pub role: Option<String>,
    pub parent: Option<String>,
}
#[derive(Serialize)]
pub struct MessageRow {
    pub id: i64,
    pub sender: String,
    pub subject: String,
    pub date: String,
    pub unread: bool,
    pub starred: bool,
    pub flagged: bool,
    pub pinned: bool,
    pub has_attachments: Option<bool>,
    pub local: bool,
    pub outlook_account: Option<String>,
    pub in_trash: bool,
    pub in_junk: bool,
    pub thread: Option<String>,
    pub thread_count: usize,
    pub thread_unread: usize,
}
#[derive(Serialize)]
pub struct MessagePage {
    pub rows: Vec<MessageRow>,
    pub more: bool,
}
#[derive(Serialize)]
pub struct Message {
    pub folder: String,
    pub sender: String,
    pub recipient: String,
    pub subject: String,
    pub date: String,
    pub body: String,
    pub html_body: Option<String>,
    pub allow_remote_images: bool,
}

impl Workspace {
    pub fn open(path: &Path) -> std::result::Result<Self, StoreError> {
        Self::connect(path, false)
    }

    pub fn open_for_contacts(path: &Path) -> std::result::Result<Self, StoreError> {
        Self::connect(path, true)
    }

    fn connect(path: &Path, write: bool) -> std::result::Result<Self, StoreError> {
        if !path.is_file() {
            return Err(StoreError::Missing);
        }
        // Do not use immutable=1: it can ignore changes in an existing SQLite WAL.
        let connection = Connection::open_with_flags(
            path,
            (if write {
                OpenFlags::SQLITE_OPEN_READ_WRITE
            } else {
                OpenFlags::SQLITE_OPEN_READ_ONLY
            }) | OpenFlags::SQLITE_OPEN_NO_MUTEX,
        )?;
        connection.busy_timeout(Duration::from_secs(4))?;
        connection.pragma_update(None, "query_only", !write)?;
        connection.pragma_update(None, "foreign_keys", true)?;
        connection.pragma_update(None, "trusted_schema", false)?;
        let version = connection.pragma_query_value(None, "user_version", |row| row.get(0))?;
        if version != SCHEMA {
            return Err(StoreError::Unsupported(version));
        }
        search::register(&connection)?;
        Ok(Self(connection))
    }

    pub fn folders(&self) -> Result<Vec<Folder>> {
        // Aggregate cached unread rows once, using the same placement as the exact-folder view.
        self.collect(
            &format!(
                "WITH folders AS ({FOLDER_LIST}),
                placement AS MATERIALIZED (
                    SELECT folder, CASE WHEN {REMOTE_VIEW_ROWS} THEN {REMOTE_DESTINATION} END AS destination,
                           count(*) AS unread, count(CASE WHEN starred=1 THEN 1 END) AS starred
                    FROM messages WHERE unread=1 GROUP BY folder, destination
                ),
                folder_counts AS (SELECT folder, sum(unread) AS unread FROM placement GROUP BY folder),
                remote_counts AS (
                    SELECT destination, sum(unread) AS unread FROM placement
                    WHERE destination IS NOT NULL GROUP BY destination
                ),
                role_counts AS (
                    SELECT rf.well_known, sum(rc.unread) AS unread FROM remote_counts rc
                    JOIN remote_folders rf ON rf.id=rc.destination
                    WHERE rf.well_known IN ('archive','sentitems') GROUP BY rf.well_known
                )
                SELECT f.key, f.label, f.account, f.well_known,
                       CASE WHEN f.key='starred' THEN (
                                SELECT coalesce(sum(starred), 0) FROM placement WHERE folder!='trash'
                            )
                            WHEN f.remote_id IS NOT NULL THEN coalesce(rc.unread, 0)
                            ELSE coalesce(fc.unread, 0) + coalesce(sc.unread, 0) END,
                       f.parent
                FROM folders f
                LEFT JOIN folder_counts fc ON fc.folder=f.key
                LEFT JOIN remote_counts rc ON rc.destination=f.remote_id
                LEFT JOIN role_counts sc ON f.key IN ('archive','sent') AND sc.well_known=f.well_known
                ORDER BY {FOLDER_ORDER}"
            ),
            [],
            folder_row,
        )
    }

    /// Show where cached messages from this provider folder are filed without undoing any placement.
    pub fn cached_folder_placements(&self, id: i64) -> Result<Vec<(String, String, i64)>> {
        self.collect(
            "SELECT m.folder, coalesce(l.name,m.folder), count(*)
            FROM messages m LEFT JOIN local_folders l ON m.folder='local-'||l.id
            WHERE m.remote_folder_id=? AND m.local_folder_override=1
                AND (l.id IS NOT NULL OR m.folder IN ('archive','trash','inbox','drafts','sent'))
            GROUP BY m.folder,l.name ORDER BY count(*) DESC,m.folder",
            [id],
            |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?)),
        )
    }

    pub fn messages(&self, folder: &str, search: &str, offset: u32) -> Result<MessagePage> {
        self.scoped_messages(folder, search, offset, "folder")
    }

    pub fn scoped_messages(
        &self,
        folder: &str,
        search: &str,
        offset: u32,
        scope: &str,
    ) -> Result<MessagePage> {
        self.filtered_messages(folder, search, offset, scope, &MailFilters::default())
    }

    pub fn filtered_messages(
        &self,
        folder: &str,
        search: &str,
        offset: u32,
        scope: &str,
        filters: &MailFilters,
    ) -> Result<MessagePage> {
        let mut bindings: Vec<Value> = Vec::new();
        let mut cte = "";
        let (mut clause, value) = match folder {
            "starred" => ("starred=1 AND folder!='trash'".into(), None),
            "archive" | "sent" => {
                let role = if folder == "archive" {
                    "archive"
                } else {
                    "sentitems"
                };
                (
                    format!(
                        "(folder='{folder}' OR ({REMOTE_VIEW_ROWS} AND {REMOTE_DESTINATION} IN (SELECT id FROM remote_folders WHERE well_known='{role}')))"
                    ),
                    None,
                )
            }
            _ if folder.starts_with("remote:") => (
                format!("{REMOTE_DESTINATION}=? AND {REMOTE_VIEW_ROWS}"),
                Some(
                    folder[7..]
                        .parse::<i64>()
                        .ok()
                        .map_or(Value::Null, Into::into),
                ),
            ),
            _ => ("folder=?".into(), Some(folder.to_owned().into())),
        };
        if scope == "all" {
            clause = "1".into();
        } else {
            if let Some(value) = value {
                bindings.push(value);
            }
            if scope == "subfolders" {
                let role = match folder {
                    "archive" => Some("archive"),
                    "sent" => Some("sentitems"),
                    "inbox" => Some("inbox"),
                    _ => None,
                };
                let remote = folder
                    .strip_prefix("remote:")
                    .and_then(|id| id.parse::<i64>().ok());
                cte = "WITH RECURSIVE tree(id,remote_id,account_id) AS (
                    SELECT id,remote_id,account_id FROM remote_folders WHERE id=? OR well_known=?
                    UNION SELECT c.id,c.remote_id,c.account_id FROM remote_folders c JOIN tree p
                      ON c.parent_remote_id=p.remote_id AND c.account_id=p.account_id
                  ), local(id) AS (
                    SELECT id FROM local_folders WHERE parent=? OR parent IN (SELECT 'remote:'||id FROM tree)
                    UNION SELECT c.id FROM local_folders c JOIN local p ON c.parent='local-'||p.id
                  ) ";
                clause = format!("({clause} OR ({REMOTE_DESTINATION} IN (SELECT id FROM tree) AND {REMOTE_VIEW_ROWS})
                    OR folder IN (SELECT 'local-'||id FROM local))");
                bindings.splice(
                    0..0,
                    [
                        remote.map_or(Value::Null, Into::into),
                        role.map_or(Value::Null, |role| role.to_owned().into()),
                        folder.to_owned().into(),
                    ],
                );
            }
        }
        clause = format!("({clause})");
        search::append(search, &mut clause, &mut bindings);
        if filters.unread {
            clause.push_str(" AND unread=1");
        }
        if filters.starred {
            clause.push_str(" AND starred=1");
        }
        if let Some(date) = &filters.from {
            clause.push_str(" AND substr(date,1,10)>=?");
            bindings.push(date.clone().into());
        }
        if let Some(date) = &filters.to {
            clause.push_str(" AND substr(date,1,10)<=?");
            bindings.push(date.clone().into());
        }
        if let Some(thread) = &filters.thread {
            clause.push_str(" AND inkwell_thread(subject,id)=?");
            bindings.push(thread.clone().into());
        }
        let order = if filters.oldest {
            "date ASC,id ASC"
        } else {
            "date DESC,id DESC"
        };
        bindings.extend([i64::from(PAGE_SIZE + 1).into(), i64::from(offset).into()]);
        // A missing status table (or a missing row) means unknown, not absent.
        let has_status_table = self.0.query_row(
            "SELECT EXISTS(SELECT 1 FROM main.sqlite_schema WHERE type='table' AND name='message_attachment_status')",
            [],
            |row| row.get::<_, bool>(0),
        )?;
        let attachment_status = if has_status_table {
            "(SELECT CASE WHEN typeof(s.present)='integer' AND s.present IN (0,1) THEN s.present END
              FROM main.message_attachment_status AS s WHERE s.message_id=messages.id)"
        } else {
            "NULL"
        };
        let local_metadata: bool = self.0.query_row("SELECT count(*)=2 FROM pragma_table_info('messages') WHERE name IN ('account_id','remote_key')", [], |r| r.get(0))?;
        let local = if local_metadata {
            "account_id IS NULL AND remote_key IS NULL AND remote_folder_id IS NULL AND local_destination_id IS NULL AND folder!='remote'"
        } else {
            "0"
        };
        let outlook = if local_metadata {
            "CASE WHEN remote_key LIKE account_id||':graph:%' THEN (SELECT email FROM accounts WHERE id=messages.account_id) END"
        } else {
            "NULL"
        };
        let (has_flagged, has_pin_status): (bool, bool) = self.0.query_row(
            "SELECT EXISTS(SELECT 1 FROM pragma_table_info('messages', 'main') WHERE name='flagged'),
                    EXISTS(SELECT 1 FROM main.sqlite_schema WHERE type='table' AND name='message_pin_status')",
            [],
            |r| Ok((r.get(0)?, r.get(1)?)),
        )?;
        let flagged = if has_flagged {
            "coalesce(flagged,0)"
        } else {
            "0"
        };
        let pinned = if has_pin_status {
            "EXISTS(SELECT 1 FROM main.message_pin_status AS p WHERE p.message_id=messages.id AND p.pinned=1)"
        } else {
            "0"
        };
        let columns = format!(
            "id,sender,subject,date,unread,starred,{attachment_status},({local}),{outlook},(folder='trash' OR EXISTS(SELECT 1 FROM remote_folders WHERE id=messages.remote_folder_id AND well_known='deleteditems')),{flagged},{pinned} AS preview_pinned, EXISTS(SELECT 1 FROM remote_folders f WHERE f.id=messages.remote_folder_id AND f.well_known='junkemail') AS in_junk"
        );
        let sort = match filters.grouping.as_deref() {
            Some("sender-asc") => {
                format!("inkwell_search_key(trim(sender)) ASC,preview_pinned DESC,{order}")
            }
            Some("sender-desc") => {
                format!("inkwell_search_key(trim(sender)) DESC,preview_pinned DESC,{order}")
            }
            Some("timeline") => "date DESC,id DESC".to_owned(),
            _ => format!("preview_pinned DESC,{order}"),
        };
        // Rank the full filtered result before paging, so distant replies stay together.
        let sql = if filters.threaded && filters.thread.is_none() {
            format!("{cte}SELECT * FROM (SELECT {columns}, ink_thread,
                count(*) OVER groupset, sum(unread) OVER groupset,
                row_number() OVER (groupset ORDER BY CAST({pinned} AS INTEGER) DESC,{order}) AS position
                FROM (SELECT *,inkwell_thread(subject,id) AS ink_thread FROM messages WHERE {clause}) AS messages
                WINDOW groupset AS (PARTITION BY ink_thread)) WHERE position=1
                ORDER BY {sort} LIMIT ? OFFSET ?")
        } else {
            format!(
                "{cte}SELECT {columns},NULL,1,unread FROM messages WHERE {clause} ORDER BY {sort} LIMIT ? OFFSET ?"
            )
        };
        let mut statement = self.0.prepare(&sql)?;
        let read = |row: &Row<'_>| {
            Ok(MessageRow {
                id: row.get(0)?,
                sender: row.get(1)?,
                subject: row.get(2)?,
                date: row.get(3)?,
                unread: row.get(4)?,
                starred: row.get(5)?,
                has_attachments: row.get(6)?,
                local: row.get(7)?,
                outlook_account: row.get(8)?,
                in_trash: row.get(9)?,
                flagged: row.get(10)?,
                pinned: row.get(11)?,
                in_junk: row.get(12)?,
                thread: row.get(13)?,
                thread_count: row.get::<_, i64>(14)? as usize,
                thread_unread: row.get::<_, i64>(15)? as usize,
            })
        };
        let mut rows: Vec<MessageRow> = statement
            .query_map(params_from_iter(bindings), read)?
            .collect::<Result<_>>()?;
        let more = rows.len() > PAGE_SIZE as usize;
        rows.truncate(PAGE_SIZE as usize);
        Ok(MessagePage { rows, more })
    }

    pub fn message(&self, id: i64) -> Result<Message> {
        // Older clients do not need the preview's separate image preference table.
        let has_preferences: bool = self.0.query_row(
            "SELECT EXISTS(SELECT 1 FROM main.sqlite_schema WHERE type='table' AND name='preview_remote_images')",
            [],
            |r| r.get(0),
        )?;
        let allowed = if has_preferences {
            "EXISTS(SELECT 1 FROM preview_remote_images WHERE message_id=messages.id)"
        } else {
            "0"
        };
        self.0.query_row(
            &format!("SELECT sender,recipient,subject,date,body,folder,html_body,{allowed} FROM messages WHERE id=?"),
            [id],
            |r| {
                Ok(Message {
                    sender: r.get(0)?,
                    recipient: r.get(1)?,
                    subject: r.get(2)?,
                    date: r.get(3)?,
                    body: r.get(4)?,
                    folder: r.get(5)?,
                    html_body: r.get(6)?,
                    allow_remote_images: r.get(7)?,
                })
            },
        )
    }

    pub fn set_remote_images(
        path: &Path,
        id: i64,
        html: &str,
        allow: bool,
    ) -> std::result::Result<(), StoreError> {
        let mut workspace = Self::connect(path, true)?;
        let tx = workspace
            .0
            .transaction_with_behavior(rusqlite::TransactionBehavior::Immediate)?;
        let matches: bool = tx.query_row(
            "SELECT EXISTS(SELECT 1 FROM messages WHERE id=? AND html_body=? AND html_body<>'' AND folder<>'drafts')",
            (id, html),
            |r| r.get(0),
        )?;
        if !matches {
            return Err(StoreError::Invalid(
                "This email changed. Reopen it before changing image permissions.",
            ));
        }
        tx.execute_batch(
            "CREATE TABLE IF NOT EXISTS preview_remote_images(
            message_id INTEGER PRIMARY KEY REFERENCES messages(id) ON DELETE CASCADE
        )",
        )?;
        if allow {
            tx.execute(
                "INSERT OR IGNORE INTO preview_remote_images(message_id) VALUES (?)",
                [id],
            )?;
        } else {
            tx.execute("DELETE FROM preview_remote_images WHERE message_id=?", [id])?;
        }
        tx.commit()?;
        Ok(())
    }

    fn collect<T>(
        &self,
        sql: &str,
        args: impl rusqlite::Params,
        read: impl FnMut(&Row<'_>) -> Result<T>,
    ) -> Result<Vec<T>> {
        self.0.prepare(sql)?.query_map(args, read)?.collect()
    }
}
fn folder_row(row: &Row<'_>) -> Result<Folder> {
    let well_known: Option<String> = row.get(3)?;
    let role = match well_known.as_deref() {
        Some("inbox") => Some("inbox"),
        Some("drafts") => Some("drafts"),
        Some("sentitems") => Some("sent"),
        Some("junkemail") => Some("junk"),
        Some("deleteditems") => Some("trash"),
        Some("archive") => Some("archive"),
        Some("outbox") => Some("outbox"),
        _ => None,
    };
    Ok(Folder {
        key: row.get(0)?,
        label: row.get(1)?,
        account: row.get(2)?,
        unread: row.get::<_, i64>(4)? as u64,
        role: role.map(str::to_owned),
        parent: row.get(5)?,
    })
}
