//! Provider-first mutations for connected Microsoft mail. Run on a blocking thread.

pub mod folder_read;

use inkwell_tauri::{
    OUTLOOK_FAVORITE_CATEGORY, OUTLOOK_PIN_CATEGORY, SCHEMA, ensure_message_pin_status,
};
use reqwest::{Method, Url, blocking::Client};
use rusqlite::{Connection, OpenFlags, OptionalExtension, TransactionBehavior, params};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::{
    collections::{BTreeMap, BTreeSet},
    io::Read,
    path::Path,
    time::Duration,
};

const GRAPH: &str = "https://graph.microsoft.com/v1.0/me/";
const PREFER: &str = r#"IdType="ImmutableId", outlook.body-content-type="text""#;
const MAX_BODY: u64 = 8 * 1024 * 1024;
const WORKSPACE: &str = "The Outlook cache is unavailable or uses an unsupported schema.";
const SELECTION: &str =
    "Select existing Outlook messages with a valid Microsoft account and message identity.";
const STALE: &str = "The Outlook selection changed. Refresh the mailbox before trying again.";
const CONFLICT: &str =
    "This message has unfinished provider work. Resolve it in legacy Inkwell before editing.";
const DESTINATION: &str =
    "Choose a connected Outlook folder in the same mailbox as the selected messages.";

#[derive(Debug, Deserialize)]
#[serde(tag = "action", rename_all = "snake_case", deny_unknown_fields)]
pub enum OutlookMailAction {
    SetRead { ids: Vec<i64>, read: bool },
    SetStarred { ids: Vec<i64>, starred: bool },
    SetFlagged { ids: Vec<i64>, flagged: bool },
    SetPinned { ids: Vec<i64>, pinned: bool },
    Trash { ids: Vec<i64> },
    PermanentlyDelete { ids: Vec<i64>, confirmed: bool },
    Move { ids: Vec<i64>, folder_id: i64 },
    Copy { ids: Vec<i64>, folder_id: i64 },
    Archive { ids: Vec<i64> },
    Junk { ids: Vec<i64> },
    NotJunk { ids: Vec<i64> },
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum OutlookMailStatus {
    Synchronized,
    Failed,
    Unknown,
    CachePending,
}

#[derive(Debug, Serialize)]
pub struct OutlookMailItem {
    pub id: i64,
    pub status: OutlookMailStatus,
    pub message: Option<String>,
}

#[derive(Debug, Default, Serialize)]
pub struct OutlookMailReport {
    /// Number of verified provider outcomes, including items whose cache is pending.
    pub synchronized: usize,
    pub items: Vec<OutlookMailItem>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Operation {
    Read(bool),
    NotJunk,
    FolderRead { starred: bool },
    Flag(bool),
    Category(ReservedCategory, bool),
    Folder { target: Target, copy: bool },
    Delete,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum ReservedCategory {
    Favorite,
    Pin,
}

impl ReservedCategory {
    fn name(self) -> &'static str {
        match self {
            Self::Favorite => OUTLOOK_FAVORITE_CATEGORY,
            Self::Pin => OUTLOOK_PIN_CATEGORY,
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Target {
    Cached(i64),
    Known(&'static str),
}

impl OutlookMailAction {
    fn checked(&self) -> Result<(&[i64], Operation), String> {
        use OutlookMailAction::*;
        let (ids, op) = match self {
            SetRead { ids, read } => (ids, Operation::Read(*read)),
            SetStarred { ids, starred } => (
                ids,
                Operation::Category(ReservedCategory::Favorite, *starred),
            ),
            SetFlagged { ids, flagged } => (ids, Operation::Flag(*flagged)),
            SetPinned { ids, pinned } => (ids, Operation::Category(ReservedCategory::Pin, *pinned)),
            PermanentlyDelete {
                confirmed: false, ..
            } => return Err("Confirm permanent deletion before continuing.".into()),
            PermanentlyDelete { ids, .. } => (ids, Operation::Delete),
            Trash { ids } => (
                ids,
                Operation::Folder {
                    target: Target::Known("deleteditems"),
                    copy: false,
                },
            ),
            Archive { ids } => (
                ids,
                Operation::Folder {
                    target: Target::Known("archive"),
                    copy: false,
                },
            ),
            NotJunk { ids } => (ids, Operation::NotJunk),
            Junk { ids } => (
                ids,
                Operation::Folder {
                    target: Target::Known("junkemail"),
                    copy: false,
                },
            ),
            Move { ids, folder_id } | Copy { ids, folder_id } => (
                ids,
                Operation::Folder {
                    target: Target::Cached(*folder_id),
                    copy: matches!(self, Copy { .. }),
                },
            ),
        };
        if ids.is_empty() || ids.len() > 500 || ids.iter().any(|id| *id <= 0) {
            return Err("Select between 1 and 500 valid messages.".into());
        }
        Ok((ids, op))
    }
}

#[derive(Debug, PartialEq, Eq)]
struct Folder {
    id: i64,
    account: i64,
    remote: String,
    role: String,
}

#[derive(Debug, PartialEq, Eq)]
struct Source {
    id: i64,
    account: i64,
    email: String,
    client_id: String,
    remote: String,
    folder: String,
    remote_folder: Option<Folder>,
    overridden: bool,
    local_destination: Option<i64>,
}

fn db_error(_: rusqlite::Error) -> String {
    WORKSPACE.into()
}

fn check_schema(db: &Connection) -> Result<(), String> {
    if db
        .pragma_query_value(None, "user_version", |r| r.get::<_, i64>(0))
        .map_err(db_error)?
        != SCHEMA
    {
        return Err(WORKSPACE.into());
    }
    Ok(())
}

fn open(path: &Path, writable: bool) -> Result<Connection, String> {
    let mode = if writable {
        OpenFlags::SQLITE_OPEN_READ_WRITE
    } else {
        OpenFlags::SQLITE_OPEN_READ_ONLY
    };
    let db = Connection::open_with_flags(path, mode | OpenFlags::SQLITE_OPEN_NOFOLLOW)
        .map_err(db_error)?;
    db.busy_timeout(Duration::from_secs(4)).map_err(db_error)?;
    db.pragma_update(None, "foreign_keys", true)
        .map_err(db_error)?;
    db.pragma_update(None, "trusted_schema", false)
        .map_err(db_error)?;
    check_schema(&db)?;
    Ok(db)
}

fn valid_id(id: &str) -> bool {
    // Opaque Graph IDs are passed as one URL segment, never parsed as URLs.
    !id.is_empty()
        && id.len() <= 2048
        && id
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b"-_=+/".contains(&b))
}

fn folder(db: &Connection, id: i64) -> Result<Folder, String> {
    db.query_row(
        "SELECT id,account_id,remote_id,well_known FROM main.remote_folders WHERE id=?1",
        [id],
        folder_row,
    )
    .optional()
    .map_err(db_error)?
    .filter(|f| f.id > 0 && f.account > 0 && valid_id(&f.remote))
    .ok_or_else(|| DESTINATION.into())
}

fn folder_row(r: &rusqlite::Row<'_>) -> rusqlite::Result<Folder> {
    Ok(Folder {
        id: r.get(0)?,
        account: r.get(1)?,
        remote: r.get(2)?,
        role: r.get(3)?,
    })
}

fn source(db: &Connection, id: i64) -> Result<Source, String> {
    let (account, email, client_id, key, folder_name, remote_folder, overridden, local_destination) = db.query_row(
        "SELECT a.id,a.email,a.client_id,m.remote_key,m.folder,m.remote_folder_id,m.local_folder_override,m.local_destination_id
         FROM main.messages m JOIN main.accounts a ON a.id=m.account_id
         WHERE m.id=?1 AND a.id>0 AND a.provider='microsoft' AND m.remote_key IS NOT NULL AND m.draft_key IS NULL",
        [id], |r| Ok((r.get::<_, i64>(0)?, r.get::<_, String>(1)?, r.get::<_, String>(2)?, r.get::<_, String>(3)?, r.get::<_, String>(4)?, r.get::<_, Option<i64>>(5)?, r.get::<_, bool>(6)?, r.get::<_, Option<i64>>(7)?)),
    ).optional().map_err(db_error)?.ok_or_else(|| SELECTION.to_owned())?;
    let remote = key
        .strip_prefix(&format!("{account}:graph:"))
        .filter(|remote| valid_id(remote))
        .ok_or_else(|| SELECTION.to_owned())?;
    let remote_folder = remote_folder
        .map(|folder_id| folder(db, folder_id))
        .transpose()?;
    if remote_folder.as_ref().is_some_and(|f| f.account != account) {
        return Err(SELECTION.into());
    }
    // Legacy writes can target the same remote ID even when their old local row no longer exists.
    let conflict: bool = db.query_row(
        "SELECT EXISTS(SELECT 1 FROM main.provider_jobs WHERE resource_type='mail' AND state NOT IN ('done','cancelled')
          AND (resource_id=?1 OR (account_id=?2 AND CASE WHEN json_valid(payload) THEN json_extract(payload,'$.remote_id')=?3 ELSE 1 END)))",
        params![id, account, remote], |r| r.get(0),
    ).map_err(db_error)?;
    if conflict {
        return Err(CONFLICT.into());
    }
    Ok(Source {
        id,
        account,
        email,
        client_id,
        remote: remote.into(),
        folder: folder_name,
        remote_folder,
        overridden,
        local_destination,
    })
}

fn plan(
    db: &Connection,
    ids: &[i64],
    operation: Operation,
) -> Result<(Vec<Source>, Option<Folder>), String> {
    let destination = match operation {
        Operation::Folder {
            target: Target::Cached(id),
            ..
        } => Some(folder(db, id)?),
        _ => None,
    };
    let mut sources = Vec::new();
    let mut seen = BTreeSet::new();
    for &id in ids {
        if !seen.insert(id) {
            continue;
        }
        let row = source(db, id)?;
        if destination
            .as_ref()
            .is_some_and(|f| f.account != row.account)
        {
            return Err(DESTINATION.into());
        }
        sources.push(row);
    }
    Ok((sources, destination))
}

/// Advisory local preflight. Delivery revalidates the same identities and Graph grant.
pub fn outlook_mail_capability(path: &Path, action: &OutlookMailAction) -> Result<(), String> {
    let (ids, operation) = action.checked()?;
    let db = open(path, false)?;
    let snapshot = db.unchecked_transaction().map_err(db_error)?;
    plan(&snapshot, ids, operation)?;
    Ok(())
}

pub fn apply_outlook_mail(
    path: &Path,
    action: &OutlookMailAction,
) -> Result<OutlookMailReport, String> {
    apply_with_progress(path, action, |_, _| {})
}

pub fn apply_with_progress(
    path: &Path,
    action: &OutlookMailAction,
    progress: impl FnMut(usize, usize),
) -> Result<OutlookMailReport, String> {
    run_with_progress(
        path,
        action,
        |account| {
            let (client, token) =
                crate::mail_sync::outlook_access(path, account, "Mail.ReadWrite")?;
            Ok(Graph { client, token })
        },
        progress,
    )
}

#[cfg(test)]
fn apply<G: Transport>(
    path: &Path,
    action: &OutlookMailAction,
    authorize: impl FnMut(i64) -> Result<G, String>,
) -> Result<OutlookMailReport, String> {
    run_with_progress(path, action, authorize, |_, _| {})
}

fn run_with_progress<G: Transport>(
    path: &Path,
    action: &OutlookMailAction,
    mut authorize: impl FnMut(i64) -> Result<G, String>,
    mut progress: impl FnMut(usize, usize),
) -> Result<OutlookMailReport, String> {
    let (ids, operation) = action.checked()?;
    let mut db = open(path, true)?;
    let (sources, destination) = {
        let snapshot = db.unchecked_transaction().map_err(db_error)?;
        plan(&snapshot, ids, operation)?
    };
    let mut graph = BTreeMap::new();
    for row in &sources {
        if let std::collections::btree_map::Entry::Vacant(entry) = graph.entry(row.account) {
            entry.insert(authorize(row.account)?);
        }
    }
    let mut report = OutlookMailReport::default();
    for row in &sources {
        let (status, message) = match apply_one(
            &mut db,
            row,
            destination.as_ref(),
            operation,
            &mut graph
                .get_mut(&row.account)
                .expect("planned authorization")
                .call(),
        ) {
            Ok(()) => (OutlookMailStatus::Synchronized, None),
            Err(error) => (error.status, Some(error.message)),
        };
        if matches!(
            status,
            OutlookMailStatus::Synchronized | OutlookMailStatus::CachePending
        ) {
            report.synchronized += 1;
        }
        report.items.push(OutlookMailItem {
            id: row.id,
            status,
            message,
        });
        progress(report.items.len(), report.synchronized);
    }
    Ok(report)
}

#[derive(Debug)]
struct Failure {
    status: OutlookMailStatus,
    message: String,
}

impl Failure {
    fn failed(message: impl Into<String>) -> Self {
        Self {
            status: OutlookMailStatus::Failed,
            message: message.into(),
        }
    }

    fn unknown() -> Self {
        Self { status: OutlookMailStatus::Unknown, message: "Microsoft may have applied this edit, but it could not be verified. Check Outlook before retrying.".into() }
    }

    fn cache(message: &'static str) -> Self {
        Self {
            status: OutlookMailStatus::CachePending,
            message: message.into(),
        }
    }
}

trait Transport {
    fn request(
        &mut self,
        method: Method,
        url: Url,
        body: Option<Value>,
        expected: u16,
    ) -> Result<Value, Failure>;

    fn call(&mut self) -> impl FnMut(Method, Url, Option<Value>, u16) -> Result<Value, Failure> {
        |method, url, body, expected| self.request(method, url, body, expected)
    }
}

struct Graph {
    client: Client,
    token: String,
}

impl Transport for Graph {
    fn request(
        &mut self,
        method: Method,
        url: Url,
        body: Option<Value>,
        expected: u16,
    ) -> Result<Value, Failure> {
        let mutating = method != Method::GET;
        let unreadable = || {
            if mutating {
                Failure::unknown()
            } else {
                Failure::failed(
                    "Could not verify the Outlook message or folder in Microsoft Graph.",
                )
            }
        };
        let mut request = self
            .client
            .request(method, url)
            .bearer_auth(&self.token)
            .header("Prefer", PREFER);
        if let Some(body) = body {
            request = request
                .header("Content-Type", "application/json")
                .body(body.to_string());
        }
        let response = request.send().map_err(|_| unreadable())?;
        let status = response.status();
        if status.as_u16() != expected {
            return Err(
                if mutating
                    && (status.is_success() || status.is_server_error() || status.as_u16() == 408)
                {
                    Failure::unknown()
                } else {
                    Failure::failed(format!(
                        "Microsoft rejected the Outlook request (HTTP {}).",
                        status.as_u16()
                    ))
                },
            );
        }
        if expected == 204 {
            return Ok(Value::Null);
        }
        if response.content_length().is_some_and(|len| len > MAX_BODY) {
            return Err(unreadable());
        }
        let mut bytes = Vec::new();
        response
            .take(MAX_BODY + 1)
            .read_to_end(&mut bytes)
            .map_err(|_| unreadable())?;
        if bytes.len() as u64 > MAX_BODY {
            return Err(unreadable());
        }
        serde_json::from_slice(&bytes).map_err(|_| unreadable())
    }
}

fn endpoint(collection: &str, id: &str, operation: Option<&str>, select: Option<&str>) -> Url {
    let mut url = Url::parse(GRAPH).expect("fixed Graph URL");
    {
        let mut path = url.path_segments_mut().expect("Graph base URL");
        path.pop_if_empty().push(collection).push(id);
        if let Some(operation) = operation {
            path.push(operation);
        }
    }
    if let Some(select) = select {
        url.query_pairs_mut().append_pair("$select", select);
    }
    url
}

fn identity(value: &Value, field: &str) -> Option<String> {
    value
        .get(field)
        .and_then(Value::as_str)
        .filter(|id| valid_id(id))
        .map(str::to_owned)
}

fn get_target(
    request: &mut impl FnMut(Method, Url, Option<Value>, u16) -> Result<Value, Failure>,
    target: Target,
    destination: Option<&Folder>,
) -> Result<String, Failure> {
    let reference = match target {
        Target::Known(role) => role,
        Target::Cached(_) => {
            &destination
                .ok_or_else(|| Failure::failed(DESTINATION))?
                .remote
        }
    };
    let data = request(
        Method::GET,
        endpoint("mailFolders", reference, None, Some("id")),
        None,
        200,
    )?;
    identity(&data, "id")
        .filter(|id| match target {
            Target::Known(_) => !id.eq_ignore_ascii_case(reference),
            Target::Cached(_) => id == reference,
        })
        .ok_or_else(|| {
            Failure::failed("Microsoft returned an unexpected Outlook destination folder.")
        })
}

fn recheck(db: &Connection, row: &Source, destination: Option<&Folder>) -> Result<(), Failure> {
    check_schema(db).map_err(Failure::failed)?;
    if source(db, row.id).map_err(Failure::failed)? != *row
        || destination.is_some_and(|f| folder(db, f.id).as_ref() != Ok(f))
    {
        return Err(Failure::failed(STALE));
    }
    Ok(())
}

fn categories(data: &Value) -> Option<Vec<&str>> {
    data["categories"]
        .as_array()?
        .iter()
        .map(Value::as_str)
        .collect()
}

fn apply_category(
    db: &mut Connection,
    row: &Source,
    category: ReservedCategory,
    enabled: bool,
    request: &mut impl FnMut(Method, Url, Option<Value>, u16) -> Result<Value, Failure>,
) -> Result<(), Failure> {
    // Keep the category read/modify/write together so Inkwell's concurrent edits
    // do not replace one another's category lists.
    let tx = db
        .transaction_with_behavior(TransactionBehavior::Immediate)
        .map_err(|_| Failure::failed(WORKSPACE))?;
    recheck(&tx, row, None)?;
    if matches!(category, ReservedCategory::Pin) {
        ensure_message_pin_status(&tx).map_err(|_| Failure::failed(WORKSPACE))?;
    }
    let current = request(
        Method::GET,
        endpoint("messages", &row.remote, None, Some("id,categories")),
        None,
        200,
    )?;
    let mut expected = categories(&current)
        .filter(|_| identity(&current, "id").as_deref() == Some(&*row.remote))
        .ok_or_else(|| {
            Failure::failed("Microsoft returned an unexpected Outlook message or category list.")
        })?;
    let is_reserved = |name: &&str| name.eq_ignore_ascii_case(category.name());
    if expected.iter().any(is_reserved) != enabled {
        if enabled {
            expected.push(category.name());
        } else {
            expected.retain(|name| !is_reserved(name));
        }
        let response = request(
            Method::PATCH,
            endpoint("messages", &row.remote, None, None),
            Some(json!({"categories":expected})),
            200,
        )?;
        let mut actual = categories(&response)
            .filter(|_| identity(&response, "id").as_deref() == Some(&*row.remote))
            .ok_or_else(Failure::unknown)?;
        expected.sort_unstable();
        actual.sort_unstable();
        if actual != expected {
            return Err(Failure::unknown());
        }
    }
    update_cache(&tx, row, CacheUpdate::Category(category, enabled))
        .map_err(|_| Failure::cache(CACHE_PENDING))?;
    tx.commit().map_err(|_| Failure::cache(CACHE_PENDING))?;
    Ok(())
}

fn apply_one(
    db: &mut Connection,
    row: &Source,
    destination: Option<&Folder>,
    operation: Operation,
    request: &mut impl FnMut(Method, Url, Option<Value>, u16) -> Result<Value, Failure>,
) -> Result<(), Failure> {
    if let Operation::Category(category, enabled) = operation {
        return apply_category(db, row, category, enabled, request);
    }
    recheck(db, row, destination)?;
    let marking_read = matches!(
        operation,
        Operation::Read(true) | Operation::FolderRead { .. }
    );
    let fields = if marking_read {
        "id,parentFolderId,isReadReceiptRequested"
    } else {
        "id,parentFolderId"
    };
    let current = request(
        Method::GET,
        endpoint("messages", &row.remote, None, Some(fields)),
        None,
        200,
    )?;
    let parent = identity(&current, "parentFolderId")
        .filter(|_| identity(&current, "id").as_deref() == Some(&*row.remote))
        .ok_or_else(|| {
            Failure::failed("Microsoft returned an unexpected Outlook message identity.")
        })?;
    if marking_read && current["isReadReceiptRequested"].as_bool() != Some(false) {
        return Err(Failure::failed(
            "Left unread because a read receipt was requested or Microsoft could not rule one out.",
        ));
    }
    // Resolve each message separately: a selection can span rules and accounts.
    let restored;
    let (operation, destination) = if operation == Operation::NotJunk {
        let junk = get_target(request, Target::Known("junkemail"), None)?;
        if parent != junk {
            return Err(Failure::failed(
                "This message is no longer in Outlook Junk. Refresh before retrying.",
            ));
        }
        let target = match crate::mail_rules::restore_destination(db, &row.email, row.id)
            .map_err(|_| Failure::failed(WORKSPACE))?
        {
            Some(OutlookMailAction::Move { folder_id, .. }) => Target::Cached(folder_id),
            Some(OutlookMailAction::Archive { .. }) => Target::Known("archive"),
            _ => Target::Known("inbox"),
        };
        restored = if let Target::Cached(id) = target {
            let f = folder(db, id).map_err(Failure::failed)?;
            if f.account != row.account || f.remote == junk {
                return Err(Failure::failed(DESTINATION));
            }
            Some(f)
        } else {
            None
        };
        (
            Operation::Folder {
                target,
                copy: false,
            },
            restored.as_ref(),
        )
    } else {
        (operation, destination)
    };
    let target = match operation {
        Operation::Folder { target, .. } => Some(get_target(request, target, destination)?),
        Operation::Delete => {
            let trash = get_target(request, Target::Known("deleteditems"), None)?;
            if parent != trash {
                return Err(Failure::failed(
                    "Permanent deletion is allowed only for messages in Outlook Deleted Items.",
                ));
            }
            None
        }
        _ => None,
    };
    // Serialize validation, delivery, and acknowledgement with workspace writers, but do
    // not lock the database during authorization or read-only Graph requests.
    let tx = db
        .transaction_with_behavior(TransactionBehavior::Immediate)
        .map_err(|_| Failure::failed(WORKSPACE))?;
    recheck(&tx, row, destination)?;
    let update = match operation {
        Operation::NotJunk => unreachable!("resolved before delivery"),
        Operation::Read(_) | Operation::FolderRead { .. } => {
            if let Operation::FolderRead { starred } = operation {
                let still_selected: bool = tx
                    .query_row(
                        "SELECT unread=1 AND (NOT ?2 OR starred=1) FROM main.messages WHERE id=?1",
                        params![row.id, starred],
                        |r| r.get(0),
                    )
                    .map_err(|_| Failure::failed(WORKSPACE))?;
                if !still_selected
                    || row
                        .remote_folder
                        .as_ref()
                        .is_some_and(|f| f.remote != parent)
                {
                    return Err(Failure::failed(STALE));
                }
            }
            let read = marking_read;
            let data = request(
                Method::PATCH,
                endpoint("messages", &row.remote, None, None),
                Some(json!({"isRead": read})),
                200,
            )?;
            if identity(&data, "id").as_deref() != Some(&*row.remote)
                || data["isRead"].as_bool() != Some(read)
            {
                return Err(Failure::unknown());
            }
            CacheUpdate::Read(read)
        }
        Operation::Flag(flagged) => {
            let flag = if flagged { "flagged" } else { "notFlagged" };
            let data = request(
                Method::PATCH,
                endpoint("messages", &row.remote, None, None),
                Some(json!({"flag": {"flagStatus": flag}})),
                200,
            )?;
            if identity(&data, "id").as_deref() != Some(&*row.remote)
                || data["flag"]["flagStatus"].as_str() != Some(flag)
            {
                return Err(Failure::unknown());
            }
            CacheUpdate::Flag(flagged)
        }
        Operation::Category(..) => unreachable!("category edits are handled separately"),
        Operation::Delete => {
            request(
                Method::POST,
                endpoint("messages", &row.remote, Some("permanentDelete"), None),
                None,
                204,
            )?;
            CacheUpdate::Delete
        }
        Operation::Folder { target: kind, copy } => {
            let target = target.expect("verified target");
            let cache_move = if copy {
                None
            } else {
                let actual = tx.query_row("SELECT id,account_id,remote_id,well_known FROM main.remote_folders WHERE account_id=?1 AND remote_id=?2", params![row.account, target], folder_row)
                    .optional().map_err(|_| Failure::failed(WORKSPACE))?;
                let cached_role = actual.as_ref().map_or("", |f| f.role.as_str());
                let role = match kind {
                    Target::Known(role) => role,
                    Target::Cached(_) => cached_role,
                };
                let placement = match (role, actual.is_some()) {
                    ("deleteditems", _) => "trash",
                    ("inbox", _) => "inbox",
                    ("archive", _) if cached_role != "archive" => "archive",
                    (_, true) => "remote",
                    _ => {
                        return Err(Failure::failed(
                            "Discover the Outlook destination folder before moving this message. No provider change was made.",
                        ));
                    }
                };
                Some(CacheUpdate::Move(placement, actual.map(|f| f.id)))
            };
            if copy || parent != target {
                let action = if copy { "copy" } else { "move" };
                let data = request(
                    Method::POST,
                    endpoint("messages", &row.remote, Some(action), None),
                    Some(json!({"destinationId": target})),
                    201,
                )?;
                if identity(&data, "id").is_none_or(|id| (id != row.remote) != copy)
                    || identity(&data, "parentFolderId").as_deref() != Some(&*target)
                {
                    return Err(Failure::unknown());
                }
            }
            cache_move.ok_or_else(|| {
                Failure::cache(
                    "Copied in Outlook. Sync the destination folder to load the server copy.",
                )
            })?
        }
    };
    update_cache(&tx, row, update).map_err(|_| Failure::cache(CACHE_PENDING))?;
    tx.commit().map_err(|_| Failure::cache(CACHE_PENDING))?;
    Ok(())
}

const CACHE_PENDING: &str = "Microsoft confirmed the edit, but Inkwell could not update its cache. Check Outlook before retrying.";

enum CacheUpdate {
    Read(bool),
    Flag(bool),
    Category(ReservedCategory, bool),
    Move(&'static str, Option<i64>),
    Delete,
}

fn update_cache(db: &Connection, row: &Source, update: CacheUpdate) -> rusqlite::Result<()> {
    let key = format!("{}:graph:{}", row.account, row.remote);
    let changed = match update {
        CacheUpdate::Read(read) => db.execute("UPDATE main.messages SET unread=?4 WHERE id=?1 AND account_id=?2 AND remote_key=?3", params![row.id, row.account, key, !read])?,
        CacheUpdate::Flag(flagged) => db.execute("UPDATE main.messages SET flagged=?4 WHERE id=?1 AND account_id=?2 AND remote_key=?3", params![row.id, row.account, key, flagged])?,
        CacheUpdate::Category(ReservedCategory::Favorite, starred) => db.execute("UPDATE main.messages SET starred=?4 WHERE id=?1 AND account_id=?2 AND remote_key=?3", params![row.id, row.account, key, starred])?,
        CacheUpdate::Category(ReservedCategory::Pin, pinned) => db.execute(
            "INSERT INTO main.message_pin_status(message_id,pinned)
             SELECT id,?4 FROM main.messages WHERE id=?1 AND account_id=?2 AND remote_key=?3
             ON CONFLICT(message_id) DO UPDATE SET pinned=excluded.pinned",
            params![row.id, row.account, key, pinned],
        )?,
        CacheUpdate::Move(placement, destination) => db.execute(
            "UPDATE main.messages SET folder=?4,remote_folder_id=?5,local_folder_override=0,local_destination_id=NULL,
               restore_folder=CASE WHEN ?4='trash' AND folder!='trash' THEN folder ELSE restore_folder END,
               restore_destination_id=CASE WHEN ?4='trash' AND folder!='trash' THEN
                 CASE WHEN local_folder_override=1 THEN local_destination_id ELSE remote_folder_id END ELSE restore_destination_id END
             WHERE id=?1 AND account_id=?2 AND remote_key=?3", params![row.id, row.account, key, placement, destination])?,
        CacheUpdate::Delete => {
            // Keep a completed legacy-compatible tombstone so a stale import cannot resurrect it.
            db.execute("INSERT INTO main.provider_jobs(account_id,resource_type,resource_id,kind,payload,state,remote_id)
                        VALUES (?1,'mail',?2,'delete',?3,'done',?4)", params![row.account, row.id, json!({"remote_id": row.remote}).to_string(), row.remote])?;
            db.execute("DELETE FROM main.messages WHERE id=?1 AND account_id=?2 AND remote_key=?3", params![row.id, row.account, key])?
        }
    };
    if changed != 1 {
        return Err(rusqlite::Error::QueryReturnedNoRows);
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::VecDeque;

    fn workspace() -> (tempfile::TempDir, std::path::PathBuf) {
        let temp = tempfile::tempdir().unwrap();
        let path = temp.path().join("cache.db");
        let db = Connection::open(&path).unwrap();
        db.pragma_update(None, "user_version", SCHEMA).unwrap();
        db.execute_batch("CREATE TABLE accounts(id INTEGER PRIMARY KEY,email TEXT,client_id TEXT,provider TEXT);
            CREATE TABLE remote_folders(id INTEGER PRIMARY KEY,account_id INTEGER,remote_id TEXT,well_known TEXT);
            CREATE TABLE messages(id INTEGER PRIMARY KEY,account_id INTEGER,remote_key TEXT,folder TEXT,remote_folder_id INTEGER,
              local_folder_override INTEGER DEFAULT 0,local_destination_id INTEGER,restore_folder TEXT DEFAULT 'inbox',restore_destination_id INTEGER,
              draft_key TEXT,unread INTEGER DEFAULT 1,starred INTEGER DEFAULT 0,flagged INTEGER DEFAULT 0);
            CREATE TABLE provider_jobs(id INTEGER PRIMARY KEY,account_id INTEGER,resource_type TEXT,resource_id INTEGER,kind TEXT,payload TEXT,state TEXT,remote_id TEXT);
            CREATE TABLE attachment_views(message_id INTEGER PRIMARY KEY REFERENCES messages(id) ON DELETE CASCADE,state TEXT);
            INSERT INTO accounts VALUES (1,'one@example.test','client','microsoft'),(2,'two@example.test','client','microsoft'),(3,'imap@example.test','client','imap');
            INSERT INTO remote_folders VALUES (7,1,'InboxID','inbox'),(8,1,'TrashID','deleteditems'),(9,1,'other/+==',''),(10,2,'other-account',''),(11,1,'JunkID','junkemail');
            INSERT INTO messages(id,account_id,remote_key,folder,remote_folder_id) VALUES
               (4,1,'1:graph:row/+==','inbox',7),(5,2,'2:graph:valid','remote',10),(6,1,'2:graph:forged','inbox',7),
               (7,1,'1:graph:invalid?path','inbox',7),(8,3,'3:graph:imap','inbox',NULL),(9,1,'1:graph:folder-mismatch','remote',10),
               (10,NULL,NULL,'inbox',NULL);
            INSERT INTO attachment_views VALUES(4,'cache');").unwrap();
        (temp, path)
    }

    type Call = (
        Method,
        &'static str,
        Option<Value>,
        u16,
        Result<Value, Failure>,
    );
    struct Mock(VecDeque<Call>);

    impl Transport for Mock {
        fn request(
            &mut self,
            method: Method,
            url: Url,
            body: Option<Value>,
            expected: u16,
        ) -> Result<Value, Failure> {
            let (want_method, want_path, want_body, want_status, result) =
                self.0.pop_front().expect("unexpected Graph request");
            if result
                .as_ref()
                .is_ok_and(|v| v.get("isReadReceiptRequested").is_some())
            {
                assert!(url.query_pairs().any(
                    |(k, v)| k == "$select" && v == "id,parentFolderId,isReadReceiptRequested"
                ));
            }
            assert_eq!(url.scheme(), "https");
            assert_eq!(url.host_str(), Some("graph.microsoft.com"));
            assert_eq!(
                (method, url.path(), body, expected),
                (want_method, want_path, want_body, want_status)
            );
            result
        }
    }
    impl Drop for Mock {
        fn drop(&mut self) {
            if !std::thread::panicking() {
                assert!(self.0.is_empty(), "some Graph requests were not made");
            }
        }
    }
    const MESSAGE: &str = "/v1.0/me/messages/row%2F+==";

    fn get_message(parent: &str) -> Call {
        (
            Method::GET,
            MESSAGE,
            None,
            200,
            Ok(json!({"id":"row/+==","parentFolderId":parent})),
        )
    }

    fn read_preflight(receipt: Value) -> Call {
        (
            Method::GET,
            MESSAGE,
            None,
            200,
            Ok(json!({"id":"row/+==","parentFolderId":"InboxID","isReadReceiptRequested":receipt})),
        )
    }

    #[test]
    fn marking_read_requires_explicit_no_receipt_but_marking_unread_does_not() {
        let (_temp, path) = workspace();
        for call in [
            get_message("InboxID"),
            read_preflight(json!(true)),
            read_preflight(Value::Null),
            read_preflight(json!("false")),
            read_preflight(json!(0)),
        ] {
            let report = perform(
                &path,
                OutlookMailAction::SetRead {
                    ids: vec![4],
                    read: true,
                },
                [call],
            );
            assert_eq!(report.items[0].status, OutlookMailStatus::Failed);
            assert!(fields(&path).0);
        }
        let report = perform(
            &path,
            OutlookMailAction::SetRead {
                ids: vec![4],
                read: false,
            },
            [
                get_message("InboxID"),
                (
                    Method::PATCH,
                    MESSAGE,
                    Some(json!({"isRead":false})),
                    200,
                    Ok(json!({"id":"row/+==","isRead":false})),
                ),
            ],
        );
        assert_eq!(report.synchronized, 1);
    }

    #[test]
    fn bulk_read_checks_each_message_independently() {
        let (_temp, path) = workspace();
        Connection::open(&path).unwrap().execute(
            "INSERT INTO messages(id,account_id,remote_key,folder,remote_folder_id) VALUES(11,1,'1:graph:second','inbox',7)",
            [],
        ).unwrap();
        let second = "/v1.0/me/messages/second";
        let report = perform(
            &path,
            OutlookMailAction::SetRead {
                ids: vec![4, 11],
                read: true,
            },
            [
                read_preflight(json!(true)),
                (
                    Method::GET,
                    second,
                    None,
                    200,
                    Ok(
                        json!({"id":"second","parentFolderId":"InboxID","isReadReceiptRequested":false}),
                    ),
                ),
                (
                    Method::PATCH,
                    second,
                    Some(json!({"isRead":true})),
                    200,
                    Ok(json!({"id":"second","isRead":true})),
                ),
            ],
        );
        assert_eq!(report.synchronized, 1);
        assert_eq!(report.items[0].status, OutlookMailStatus::Failed);
        assert_eq!(report.items[1].status, OutlookMailStatus::Synchronized);
        assert!(fields(&path).0);
        assert!(
            !Connection::open(&path)
                .unwrap()
                .query_row("SELECT unread FROM messages WHERE id=11", [], |r| r
                    .get::<_, bool>(0))
                .unwrap()
        );
    }

    fn folder_workspace() -> (tempfile::TempDir, std::path::PathBuf) {
        let fixture = workspace();
        Connection::open(&fixture.1)
            .unwrap()
            .execute_batch(
                "
            ALTER TABLE messages ADD COLUMN sender TEXT DEFAULT '';
            ALTER TABLE messages ADD COLUMN subject TEXT DEFAULT '';
            ALTER TABLE messages ADD COLUMN date TEXT DEFAULT '';
            ALTER TABLE remote_folders ADD COLUMN path TEXT DEFAULT 'Outlook';
            CREATE TABLE local_folders(id INTEGER PRIMARY KEY,name TEXT,parent TEXT);
            CREATE TABLE settings(key TEXT PRIMARY KEY);
            INSERT INTO local_folders VALUES (1,'Parent',''),(2,'Child','local-1');
        ",
            )
            .unwrap();
        fixture
    }

    #[test]
    fn folder_read_pages_before_writes_and_excludes_children_and_unsafe_mail() {
        let (_temp, path) = folder_workspace();
        let db = Connection::open(&path).unwrap();
        db.execute_batch(
            "
            WITH RECURSIVE n(i) AS (VALUES(1) UNION ALL SELECT i+1 FROM n WHERE i<511)
            INSERT INTO messages(folder) SELECT 'local-1' FROM n;
            INSERT INTO messages(folder,unread) VALUES ('local-2',1),('local-1',0);
        ",
        )
        .unwrap();
        let run =
            |key| folder_read::run::<Mock>(&path, key, |_| panic!("unexpected authorization"));
        for key in [
            "",
            "all",
            "local-01",
            "local-3",
            "remote:07",
            "remote:100",
            "remote",
        ] {
            assert!(run(key).is_err());
        }
        let report = run("local-1").unwrap();
        assert_eq!(
            serde_json::to_value(report).unwrap(),
            json!({"changed":511,"failed":0,"errors":[]})
        );
        assert_eq!(run("local-1").unwrap().changed, 0);
        assert_eq!(
            db.query_row(
                "SELECT unread FROM messages WHERE folder='local-2'",
                [],
                |r| r.get::<_, i64>(0)
            )
            .unwrap(),
            1
        );
        db.execute_batch("INSERT INTO messages(folder,restore_destination_id) VALUES ('inbox',7);")
            .unwrap();
        let report = folder_read::run::<Mock>(&path, "inbox", |account| {
            assert_eq!(account, 1);
            Err("Permission denied".into())
        })
        .unwrap();
        assert_eq!((report.changed, report.failed), (1, 5));
        assert!(report.errors.contains(&"Permission denied".to_owned()));
        assert!(fields(&path).0);
        assert_eq!(
            db.query_row(
                "SELECT count(*) FROM messages WHERE folder='inbox' AND unread=0 AND id!=10",
                [],
                |r| r.get::<_, i64>(0)
            )
            .unwrap(),
            0
        );
    }

    #[test]
    fn remote_folder_read_checks_receipts_and_requires_provider_ack() {
        let (_temp, path) = folder_workspace();
        let run = |calls: Vec<Call>| {
            let mut mock = Some(Mock(calls.into()));
            folder_read::run(&path, "remote:7", |account| {
                assert_eq!(account, 1);
                Ok(mock.take().unwrap())
            })
            .unwrap()
        };
        let blocked = run(vec![read_preflight(json!(true))]);
        assert_eq!((blocked.changed, blocked.failed), (0, 3));
        assert!(fields(&path).0);
        let mut moved = read_preflight(json!(false));
        moved.4.as_mut().unwrap()["parentFolderId"] = json!("Elsewhere");
        assert_eq!(run(vec![moved]).changed, 0);
        assert!(fields(&path).0);
        let report = run(vec![
            read_preflight(json!(false)),
            (
                Method::PATCH,
                MESSAGE,
                Some(json!({"isRead":true})),
                200,
                Ok(json!({"id":"row/+==","isRead":true})),
            ),
        ]);
        assert_eq!((report.changed, report.failed), (1, 2));
        assert!(!fields(&path).0);
    }

    fn get_categories(items: Value) -> Call {
        (
            Method::GET,
            MESSAGE,
            None,
            200,
            Ok(json!({"id":"row/+==","categories":items})),
        )
    }

    fn patch_categories(expected: Value, response: Value) -> Call {
        (
            Method::PATCH,
            MESSAGE,
            Some(json!({"categories":expected})),
            200,
            Ok(response),
        )
    }

    fn get_folder(path: &'static str, id: &str) -> Call {
        (Method::GET, path, None, 200, Ok(json!({"id":id})))
    }

    fn perform(
        path: &Path,
        action: OutlookMailAction,
        calls: impl IntoIterator<Item = Call>,
    ) -> OutlookMailReport {
        let mut mock = Some(Mock(calls.into_iter().collect()));
        apply(path, &action, |account| {
            assert_eq!(account, 1);
            Ok(mock.take().expect("authorized more than once"))
        })
        .unwrap()
    }

    fn fields(path: &Path) -> (bool, bool, bool, String, Option<i64>) {
        Connection::open(path)
            .unwrap()
            .query_row(
                "SELECT unread,starred,flagged,folder,remote_folder_id FROM messages WHERE id=4",
                [],
                |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?, r.get(4)?)),
            )
            .unwrap()
    }

    #[test]
    fn local_preflight_rejects_forged_mixed_or_conflicting_identity_without_authorizing() {
        let (_temp, path) = workspace();
        for id in [6, 7, 8, 9, 10, 999] {
            let action = OutlookMailAction::SetRead {
                ids: vec![4, id],
                read: true,
            };
            assert!(outlook_mail_capability(&path, &action).is_err());
            assert!(
                apply::<Mock>(&path, &action, |_| panic!("invalid selection authorized")).is_err()
            );
        }
        assert!(
            outlook_mail_capability(
                &path,
                &OutlookMailAction::Move {
                    ids: vec![4, 5],
                    folder_id: 9
                }
            )
            .is_err()
        );
        assert!(
            outlook_mail_capability(
                &path,
                &OutlookMailAction::Copy {
                    ids: vec![4],
                    folder_id: 10
                }
            )
            .is_err()
        );
        assert!(
            outlook_mail_capability(
                &path,
                &OutlookMailAction::PermanentlyDelete {
                    ids: vec![4],
                    confirmed: false
                }
            )
            .is_err()
        );
        Connection::open(&path).unwrap().execute("INSERT INTO provider_jobs(account_id,resource_type,resource_id,kind,payload,state) VALUES (1,'mail',99,'patch',?1,'failed')", [r#"{"remote_id":"row/+=="}"#]).unwrap();
        assert_eq!(
            outlook_mail_capability(&path, &OutlookMailAction::Trash { ids: vec![4] }),
            Err(CONFLICT.into())
        );
    }

    #[test]
    fn read_and_flag_commit_only_after_matching_acknowledgment() {
        let (_temp, path) = workspace();
        let report = perform(
            &path,
            OutlookMailAction::SetRead {
                ids: vec![4, 4],
                read: true,
            },
            [
                read_preflight(json!(false)),
                (
                    Method::PATCH,
                    MESSAGE,
                    Some(json!({"isRead":true})),
                    200,
                    Ok(json!({"id":"row/+==","isRead":true})),
                ),
            ],
        );
        assert_eq!(report.synchronized, 1);
        assert_eq!(report.items.len(), 1);
        assert!(!fields(&path).0);
        let report = perform(
            &path,
            OutlookMailAction::SetFlagged {
                ids: vec![4],
                flagged: true,
            },
            [
                get_message("InboxID"),
                (
                    Method::PATCH,
                    MESSAGE,
                    Some(json!({"flag":{"flagStatus":"flagged"}})),
                    200,
                    Ok(json!({"id":"unexpected","flag":{"flagStatus":"flagged"}})),
                ),
            ],
        );
        assert_eq!(report.items[0].status, OutlookMailStatus::Unknown);
        assert_eq!(
            fields(&path),
            (false, false, false, "inbox".into(), Some(7))
        );
        let report = perform(
            &path,
            OutlookMailAction::SetFlagged {
                ids: vec![4],
                flagged: true,
            },
            [
                get_message("InboxID"),
                (
                    Method::PATCH,
                    MESSAGE,
                    Some(json!({"flag":{"flagStatus":"flagged"}})),
                    200,
                    Ok(json!({"id":"row/+==","flag":{"flagStatus":"flagged"}})),
                ),
            ],
        );
        assert_eq!(report.items[0].status, OutlookMailStatus::Synchronized);
        assert_eq!(fields(&path), (false, false, true, "inbox".into(), Some(7)));
        let report = perform(
            &path,
            serde_json::from_value(json!({"action":"set_flagged","ids":[4],"flagged":false}))
                .unwrap(),
            [
                get_message("InboxID"),
                (
                    Method::PATCH,
                    MESSAGE,
                    Some(json!({"flag":{"flagStatus":"notFlagged"}})),
                    200,
                    Ok(json!({"id":"row/+==","flag":{"flagStatus":"notFlagged"}})),
                ),
            ],
        );
        assert_eq!(report.synchronized, 1);
        assert!(!fields(&path).2);
    }

    #[test]
    fn category_edits_preserve_other_categories_and_do_not_change_the_flag() {
        let (_temp, path) = workspace();
        let db = Connection::open(&path).unwrap();
        let pin = || {
            db.query_row(
                "SELECT pinned FROM message_pin_status WHERE message_id=4",
                [],
                |r| r.get::<_, bool>(0),
            )
            .unwrap()
        };
        let favorite = |starred| {
            serde_json::from_value(json!({"action":"set_starred","ids":[4],"starred":starred}))
                .unwrap()
        };
        let pinned = |pinned| {
            serde_json::from_value(json!({"action":"set_pinned","ids":[4],"pinned":pinned}))
                .unwrap()
        };
        let both = json!(["Client", OUTLOOK_FAVORITE_CATEGORY, OUTLOOK_PIN_CATEGORY]);
        let starred = json!(["Client", OUTLOOK_FAVORITE_CATEGORY]);
        let pin_only = json!(["Client", OUTLOOK_PIN_CATEGORY]);
        let ack = |items| json!({"id":"row/+==","categories":items});

        let report = perform(
            &path,
            favorite(true),
            [
                get_categories(json!(["Client"])),
                patch_categories(starred.clone(), ack(starred.clone())),
            ],
        );
        assert_eq!(report.synchronized, 1);
        assert!(fields(&path).1);
        assert!(!fields(&path).2);

        let report = perform(
            &path,
            pinned(true),
            [
                get_categories(starred.clone()),
                patch_categories(
                    both.clone(),
                    ack(json!([
                        OUTLOOK_PIN_CATEGORY,
                        "Client",
                        OUTLOOK_FAVORITE_CATEGORY
                    ])),
                ),
            ],
        );
        assert_eq!(report.synchronized, 1);
        assert!(pin());

        let report = perform(
            &path,
            favorite(false),
            [
                get_categories(both.clone()),
                patch_categories(pin_only.clone(), ack(json!([OUTLOOK_PIN_CATEGORY]))),
            ],
        );
        assert_eq!(report.items[0].status, OutlookMailStatus::Unknown);
        assert!(fields(&path).1);

        let report = perform(
            &path,
            favorite(false),
            [
                get_categories(both),
                patch_categories(pin_only.clone(), ack(pin_only.clone())),
            ],
        );
        assert_eq!(report.synchronized, 1);
        assert!(!fields(&path).1);
        assert!(pin());

        let report = perform(
            &path,
            pinned(true),
            [get_categories(json!(["Client", "inkwell pinned"]))],
        );
        assert_eq!(report.synchronized, 1);
        assert!(pin());
        let report = perform(
            &path,
            pinned(false),
            [get_categories(json!(["Client", 123]))],
        );
        assert_eq!(report.items[0].status, OutlookMailStatus::Failed);
        assert!(pin());
        let report = perform(
            &path,
            pinned(false),
            [
                get_categories(pin_only),
                patch_categories(json!(["Client"]), ack(json!(["Client"]))),
            ],
        );
        assert_eq!(report.synchronized, 1);
        assert!(!pin());
    }

    #[test]
    fn trash_moves_then_permanent_delete_requires_provider_trash_and_204() {
        let (_temp, path) = workspace();
        let trash = || get_folder("/v1.0/me/mailFolders/deleteditems", "TrashID");
        let delete = || OutlookMailAction::PermanentlyDelete {
            ids: vec![4],
            confirmed: true,
        };
        let report = perform(&path, delete(), [get_message("InboxID"), trash()]);
        assert_eq!(report.items[0].status, OutlookMailStatus::Failed);
        assert_eq!(fields(&path).3, "inbox");
        let report = perform(
            &path,
            OutlookMailAction::Trash { ids: vec![4] },
            [
                get_message("InboxID"),
                trash(),
                (
                    Method::POST,
                    "/v1.0/me/messages/row%2F+==/move",
                    Some(json!({"destinationId":"TrashID"})),
                    201,
                    Ok(json!({"id":"row/+==","parentFolderId":"TrashID"})),
                ),
            ],
        );
        assert_eq!(report.items[0].status, OutlookMailStatus::Synchronized);
        assert_eq!(fields(&path), (true, false, false, "trash".into(), Some(8)));
        let report = perform(
            &path,
            delete(),
            [
                get_message("TrashID"),
                trash(),
                (
                    Method::POST,
                    "/v1.0/me/messages/row%2F+==/permanentDelete",
                    None,
                    204,
                    Err(Failure::unknown()),
                ),
            ],
        );
        assert_eq!(report.items[0].status, OutlookMailStatus::Unknown);
        assert_eq!(fields(&path).3, "trash");
        let report = perform(
            &path,
            delete(),
            [
                get_message("TrashID"),
                trash(),
                (
                    Method::POST,
                    "/v1.0/me/messages/row%2F+==/permanentDelete",
                    None,
                    204,
                    Ok(Value::Null),
                ),
            ],
        );
        assert_eq!(report.items[0].status, OutlookMailStatus::Synchronized);
        let db = Connection::open(&path).unwrap();
        let ok: bool = db.query_row("SELECT NOT EXISTS(SELECT 1 FROM messages WHERE id=4) AND NOT EXISTS(SELECT 1 FROM attachment_views WHERE message_id=4)
            AND EXISTS(SELECT 1 FROM provider_jobs WHERE resource_id=4 AND state='done' AND kind='delete' AND json_extract(payload,'$.remote_id')='row/+==')", [], |r| r.get(0)).unwrap();
        assert!(ok);
    }

    #[test]
    fn copy_does_not_change_original_and_requires_new_id() {
        let (_temp, path) = workspace();
        for (returned_id, status) in [
            ("row/+==", OutlookMailStatus::Unknown),
            ("new-message", OutlookMailStatus::CachePending),
        ] {
            let report = perform(
                &path,
                OutlookMailAction::Copy {
                    ids: vec![4],
                    folder_id: 9,
                },
                [
                    get_message("InboxID"),
                    get_folder("/v1.0/me/mailFolders/other%2F+==", "other/+=="),
                    (
                        Method::POST,
                        "/v1.0/me/messages/row%2F+==/copy",
                        Some(json!({"destinationId":"other/+=="})),
                        201,
                        Ok(json!({"id":returned_id,"parentFolderId":"other/+=="})),
                    ),
                ],
            );
            assert_eq!(report.items[0].status, status);
            assert_eq!(
                report.synchronized,
                usize::from(status == OutlookMailStatus::CachePending)
            );
            assert_eq!(fields(&path).3, "inbox");
        }
    }

    #[test]
    fn move_archive_and_junk_update_cache_with_verified_destinations() {
        let (_temp, path) = workspace();
        for (action, parent, route, target, placement, folder_id) in [
            (
                OutlookMailAction::Move {
                    ids: vec![4],
                    folder_id: 9,
                },
                "InboxID",
                "/v1.0/me/mailFolders/other%2F+==",
                "other/+==",
                "remote",
                Some(9),
            ),
            (
                OutlookMailAction::Archive { ids: vec![4] },
                "other/+==",
                "/v1.0/me/mailFolders/archive",
                "ArchiveID",
                "archive",
                None,
            ),
            (
                OutlookMailAction::Junk { ids: vec![4] },
                "ArchiveID",
                "/v1.0/me/mailFolders/junkemail",
                "JunkID",
                "remote",
                Some(11),
            ),
        ] {
            let report = perform(
                &path,
                action,
                [
                    get_message(parent),
                    get_folder(route, target),
                    (
                        Method::POST,
                        "/v1.0/me/messages/row%2F+==/move",
                        Some(json!({"destinationId":target})),
                        201,
                        Ok(json!({"id":"row/+==","parentFolderId":target})),
                    ),
                ],
            );
            assert_eq!(report.items[0].status, OutlookMailStatus::Synchronized);
            let state = fields(&path);
            assert_eq!((state.3.as_str(), state.4), (placement, folder_id));
        }
    }

    #[test]
    fn not_junk_checks_provider_and_restores_to_inbox_or_rule_folder() {
        for use_rule in [false, true] {
            let (_temp, path) = workspace();
            let db = Connection::open(&path).unwrap();
            db.execute(
                "UPDATE messages SET folder='remote',remote_folder_id=11 WHERE id=4",
                [],
            )
            .unwrap();
            if use_rule {
                db.execute_batch("ALTER TABLE messages ADD COLUMN sender TEXT DEFAULT 'billing@example.test'; ALTER TABLE messages ADD COLUMN subject TEXT DEFAULT 'Invoice'; ALTER TABLE messages ADD COLUMN body TEXT DEFAULT ''; ALTER TABLE messages ADD COLUMN recipient TEXT DEFAULT '';").unwrap();
                let rule=serde_json::from_value(json!({"id":null,"revision":0,"name":"Bills","account":"one@example.test","field":"subject","contains":"invoice","action":"move","destination":9,"enabled":true})).unwrap();
                crate::mail_rules::manage(&path, "save", Some(rule)).unwrap();
            }
            let (route, target, placement, folder_id) = if use_rule {
                ("/v1.0/me/mailFolders/other%2F+==", "other/+==", "remote", 9)
            } else {
                ("/v1.0/me/mailFolders/inbox", "InboxID", "inbox", 7)
            };
            let report = perform(
                &path,
                OutlookMailAction::NotJunk { ids: vec![4] },
                [
                    get_message("JunkID"),
                    get_folder("/v1.0/me/mailFolders/junkemail", "JunkID"),
                    get_folder(route, target),
                    (
                        Method::POST,
                        "/v1.0/me/messages/row%2F+==/move",
                        Some(json!({"destinationId":target})),
                        201,
                        Ok(json!({"id":"row/+==","parentFolderId":target})),
                    ),
                ],
            );
            assert_eq!(report.synchronized, 1);
            let state = fields(&path);
            assert_eq!((state.3.as_str(), state.4), (placement, Some(folder_id)));
            let stale = perform(
                &path,
                OutlookMailAction::NotJunk { ids: vec![4] },
                [
                    get_message(target),
                    get_folder("/v1.0/me/mailFolders/junkemail", "JunkID"),
                ],
            );
            assert_eq!(stale.synchronized, 0);
        }
    }

    #[test]
    fn does_not_move_to_uncached_junk_folder() {
        let (_temp, path) = workspace();
        Connection::open(&path)
            .unwrap()
            .execute("DELETE FROM remote_folders WHERE id=11", [])
            .unwrap();
        let report = perform(
            &path,
            OutlookMailAction::Junk { ids: vec![4] },
            [
                get_message("InboxID"),
                get_folder("/v1.0/me/mailFolders/junkemail", "JunkID"),
            ],
        );
        assert_eq!(report.items[0].status, OutlookMailStatus::Failed);
        assert_eq!(fields(&path).3, "inbox");
    }

    #[test]
    fn rejects_replaced_selection_after_authorization() {
        let (_temp, path) = workspace();
        let report = apply(&path, &OutlookMailAction::Trash { ids: vec![4] }, |_| {
            Connection::open(&path)
                .unwrap()
                .execute(
                    "UPDATE messages SET remote_key='1:graph:replacement' WHERE id=4",
                    [],
                )
                .unwrap();
            Ok(Mock(VecDeque::new()))
        })
        .unwrap();
        assert_eq!(report.items[0].status, OutlookMailStatus::Failed);
        assert_eq!(report.items[0].message.as_deref(), Some(STALE));
    }

    #[test]
    fn distinguishes_cache_failure_after_provider_write() {
        let (_temp, path) = workspace();
        Connection::open(&path).unwrap().execute_batch("CREATE TRIGGER fail_read BEFORE UPDATE OF unread ON messages BEGIN SELECT RAISE(ABORT,'fixture'); END;").unwrap();
        let report = perform(
            &path,
            OutlookMailAction::SetRead {
                ids: vec![4],
                read: true,
            },
            [
                read_preflight(json!(false)),
                (
                    Method::PATCH,
                    MESSAGE,
                    Some(json!({"isRead":true})),
                    200,
                    Ok(json!({"id":"row/+==","isRead":true})),
                ),
            ],
        );
        assert_eq!(report.items[0].status, OutlookMailStatus::CachePending);
        assert_eq!(report.synchronized, 1);
        assert!(fields(&path).0);
    }
}
