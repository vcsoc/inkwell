//! Insert-only Outlook folder import. It reads bounded Graph pages without changing
//! the archived background worker's delta state or applying mail rules.

use inkwell_tauri::{SCHEMA, vault::Vault};
use reqwest::{Url, blocking::Client, redirect::Policy};
use rusqlite::{
    Connection, OpenFlags, OptionalExtension, TransactionBehavior, functions::FunctionFlags, params,
};
use serde::{Deserialize, Serialize};
use std::{
    collections::HashSet,
    fmt,
    io::Read,
    path::Path,
    time::{Duration, SystemTime, UNIX_EPOCH},
};
use unicode_casefold::UnicodeCaseFold;
use unicode_normalization::UnicodeNormalization;

const GRAPH: &str = "https://graph.microsoft.com";
const TOKEN_ENDPOINT: &str = "https://login.microsoftonline.com/common/oauth2/v2.0/token";
const MAX_TOKEN_BYTES: u64 = 128 * 1024;
const PAGE_SIZE: usize = 25;
const MAX_PAGE_BYTES: usize = 8 * 1024 * 1024;
const MAX_LINK_BYTES: usize = 16 * 1024;
const PREFER: &str = r#"IdType="ImmutableId", outlook.body-content-type="text""#;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SyncError {
    Workspace,
    UnsupportedSchema,
    Account,
    Credential,
    AuthorizationUnavailable,
    AuthorizationStatus(u16),
    Busy,
    WorkspaceChanged,
    Graph,
    GraphStatus(u16),
    InvalidPage,
    UnsafeLink,
    RepeatedPage,
}

impl From<rusqlite::Error> for SyncError {
    fn from(error: rusqlite::Error) -> Self {
        match error.sqlite_error_code() {
            Some(rusqlite::ErrorCode::DatabaseBusy | rusqlite::ErrorCode::DatabaseLocked) => {
                Self::Busy
            }
            _ => Self::Workspace,
        }
    }
}

impl fmt::Display for SyncError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(match self {
            Self::Workspace => "Could not complete the Outlook import in this workspace.",
            Self::UnsupportedSchema => "This workspace schema is not supported for Outlook import.",
            Self::Account => "The Outlook account or cached folder is unavailable.",
            Self::Credential => "No usable Outlook grant. Reauthorize the account in legacy Inkwell.",
            Self::AuthorizationUnavailable => "Could not refresh Outlook authorization. Check your connection and retry.",
            Self::AuthorizationStatus(status) => return write!(f, "Microsoft declined credential refresh (HTTP {status}). Retry or reauthorize in legacy Inkwell."),
            Self::Busy => "The workspace is busy. Retry the Outlook import.",
            Self::WorkspaceChanged => "The workspace changed during the Outlook import. Retry to use the current state.",
            Self::Graph => "Could not read the Outlook folder from Microsoft.",
            Self::GraphStatus(status) => return write!(f, "Microsoft rejected the Outlook folder request (HTTP {status})."),
            Self::InvalidPage => "Microsoft returned an incomplete or oversized Outlook folder page.",
            Self::UnsafeLink => "Microsoft returned an unexpected Outlook folder continuation.",
            Self::RepeatedPage => "Microsoft returned a repeated Outlook folder continuation.",
        })
    }
}

impl std::error::Error for SyncError {}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize)]
pub struct SyncReport {
    pub inserted: usize,
    pub pages: usize,
    /// A continuation exists for an intermediate page; false on successful completion.
    pub more_available: bool,
}

fn workspace_reader(path: &Path) -> Result<Connection, SyncError> {
    let db = Connection::open_with_flags(
        path,
        OpenFlags::SQLITE_OPEN_READ_ONLY | OpenFlags::SQLITE_OPEN_NOFOLLOW,
    )?;
    db.busy_timeout(Duration::from_secs(4))?;
    check_schema(&db)?;
    Ok(db)
}

fn check_schema(db: &Connection) -> Result<(), SyncError> {
    let schema: i64 = db.pragma_query_value(None, "user_version", |r| r.get(0))?;
    if schema != SCHEMA {
        return Err(SyncError::UnsupportedSchema);
    }
    Ok(())
}

pub fn outlook_accounts(path: &Path) -> Result<Vec<i64>, SyncError> {
    let db = workspace_reader(path)?;
    let mut query = db.prepare("SELECT id FROM accounts WHERE provider='microsoft' ORDER BY id")?;
    Ok(query
        .query_map([], |row| row.get(0))?
        .collect::<rusqlite::Result<_>>()?)
}

/// Resolve a cached Outlook folder's local ID to its owning account without opening the vault.
pub fn outlook_folder(path: &Path, local_id: i64) -> Result<i64, SyncError> {
    let db = workspace_reader(path)?;
    Ok(cached_folder(&db, local_id)?.0)
}

/// Run on a blocking thread with a trusted workspace DB path and selected account ID.
pub fn sync_inbox(
    path: &Path,
    account_id: i64,
    progress: impl FnMut(SyncReport),
) -> Result<SyncReport, SyncError> {
    sync(path, Selection::Inbox(account_id), progress)
}

/// Run on a blocking thread. Resolves the selected cached folder and account in the
/// workspace, refreshes authorization if needed, and only reads provider messages.
pub fn sync_folder(
    path: &Path,
    local_id: i64,
    progress: impl FnMut(SyncReport),
) -> Result<SyncReport, SyncError> {
    sync(path, Selection::CachedFolder(local_id), progress)
}

fn sync(
    path: &Path,
    selection: Selection,
    mut progress: impl FnMut(SyncReport),
) -> Result<SyncReport, SyncError> {
    let mut db = Connection::open_with_flags(
        path,
        OpenFlags::SQLITE_OPEN_READ_WRITE | OpenFlags::SQLITE_OPEN_NOFOLLOW,
    )?;
    db.busy_timeout(Duration::from_secs(4))?;
    db.pragma_update(None, "foreign_keys", true)?;
    db.pragma_update(None, "trusted_schema", false)?;
    let snapshot = snapshot(&db, selection)?;
    let vault = Vault::open(path.parent().ok_or(SyncError::Credential)?)
        .map_err(|_| SyncError::Credential)?;
    let client = Client::builder()
        .https_only(true)
        .redirect(Policy::none())
        .no_proxy()
        .retry(reqwest::retry::never())
        .connect_timeout(Duration::from_secs(5))
        .timeout(Duration::from_secs(15))
        .build()
        .map_err(|_| SyncError::Graph)?;
    let mut report = SyncReport::default();
    let db = std::cell::RefCell::new(&mut db);
    let page_snapshot = std::cell::RefCell::new(None);
    let mut account_secret = snapshot.secret.clone();
    walk_folder(
        &snapshot.folder.remote_id,
        snapshot.folder.is_inbox,
        |url| {
            let db = db.borrow();
            let current = recheck(&db, selection)?;
            if !current.same_source(&snapshot) || current.secret != account_secret {
                return Err(SyncError::WorkspaceChanged);
            }
            let now = SystemTime::now()
                .duration_since(UNIX_EPOCH)
                .map_err(|_| SyncError::Credential)?
                .as_secs_f64();
            let (token, secret) =
                ensure_token(&db, &vault, &current, now, |client_id, refresh, scope| {
                    let mut form = vec![
                        ("grant_type", "refresh_token"),
                        ("client_id", client_id),
                        ("refresh_token", refresh),
                    ];
                    if let Some(scope) = scope {
                        form.push(("scope", scope));
                    }
                    let response = client
                        .post(TOKEN_ENDPOINT)
                        .form(&form)
                        .send()
                        .map_err(|_| SyncError::AuthorizationUnavailable)?;
                    if !response.status().is_success() {
                        return Err(SyncError::AuthorizationStatus(response.status().as_u16()));
                    }
                    let mut bytes = Vec::new();
                    response
                        .take(MAX_TOKEN_BYTES + 1)
                        .read_to_end(&mut bytes)
                        .map_err(|_| SyncError::AuthorizationUnavailable)?;
                    if bytes.len() as u64 > MAX_TOKEN_BYTES {
                        return Err(SyncError::AuthorizationUnavailable);
                    }
                    serde_json::from_slice(&bytes).map_err(|_| SyncError::AuthorizationUnavailable)
                })?;
            account_secret = secret;
            let expected = recheck(&db, selection)?;
            if !expected.same_source(&snapshot) || expected.secret != account_secret {
                return Err(SyncError::WorkspaceChanged);
            }
            *page_snapshot.borrow_mut() = Some(expected);
            let response = client
                .get(url)
                .bearer_auth(token)
                .header("Prefer", PREFER)
                .send()
                .map_err(|_| SyncError::Graph)?;
            if !response.status().is_success() {
                return Err(SyncError::GraphStatus(response.status().as_u16()));
            }
            if response
                .content_length()
                .is_some_and(|n| n > MAX_PAGE_BYTES as u64)
            {
                return Err(SyncError::InvalidPage);
            }
            let mut bytes = Vec::new();
            response
                .take(MAX_PAGE_BYTES as u64 + 1)
                .read_to_end(&mut bytes)
                .map_err(|_| SyncError::Graph)?;
            Ok(bytes)
        },
        |batch| {
            let expected = page_snapshot
                .borrow_mut()
                .take()
                .ok_or(SyncError::WorkspaceChanged)?;
            let page = apply(&mut db.borrow_mut(), &expected, batch)?;
            report.inserted += page.inserted;
            report.pages += 1;
            report.more_available = page.more_available;
            progress(report);
            Ok(())
        },
    )?;
    Ok(report)
}

fn cached_token(clear: &str, now: f64) -> Result<&str, SyncError> {
    #[derive(Deserialize)]
    struct Grant<'a> {
        access_token: &'a str,
        expires_at: f64,
    }
    let grant: Grant<'_> = serde_json::from_str(clear).map_err(|_| SyncError::Credential)?;
    if !grant.expires_at.is_finite()
        || grant.expires_at <= now + 120.0
        || grant.access_token.is_empty()
        || grant.access_token.len() > 32 * 1024
        || !grant.access_token.bytes().all(|b| b.is_ascii_graphic())
    {
        return Err(SyncError::Credential);
    }
    Ok(grant.access_token)
}

#[derive(Deserialize)]
struct RefreshedToken {
    access_token: String,
    expires_in: u64,
    refresh_token: Option<String>,
    scope: Option<String>,
}

fn ensure_token(
    db: &Connection,
    vault: &Vault,
    account: &Snapshot,
    now: f64,
    exchange: impl FnOnce(&str, &str, Option<&str>) -> Result<RefreshedToken, SyncError>,
) -> Result<(String, String), SyncError> {
    let clear = vault
        .unseal(&account.secret)
        .map_err(|_| SyncError::Credential)?;
    if let Ok(token) = cached_token(&clear, now) {
        return Ok((token.into(), account.secret.clone()));
    }
    let mut grant: serde_json::Value =
        serde_json::from_str(&clear).map_err(|_| SyncError::Credential)?;
    let clean_token = |value: &str| {
        !value.is_empty() && value.len() <= 32 * 1024 && value.bytes().all(|b| b.is_ascii_graphic())
    };
    let refresh = grant
        .get("refresh_token")
        .and_then(|v| v.as_str())
        .filter(|v| clean_token(v))
        .ok_or(SyncError::Credential)?;
    let scope = grant
        .get("scope")
        .and_then(|v| v.as_str())
        .filter(|v| !v.is_empty());
    if !clean_token(&account.client_id) {
        return Err(SyncError::Credential);
    }
    let fresh = exchange(&account.client_id, refresh, scope)?;
    if !clean_token(&fresh.access_token)
        || !(121..=86_400).contains(&fresh.expires_in)
        || fresh
            .refresh_token
            .as_ref()
            .is_some_and(|v| !clean_token(v))
    {
        return Err(SyncError::AuthorizationUnavailable);
    }
    grant["access_token"] = serde_json::json!(fresh.access_token);
    grant["expires_at"] = serde_json::json!(now + fresh.expires_in as f64);
    if let Some(refresh) = fresh.refresh_token {
        grant["refresh_token"] = serde_json::json!(refresh);
    }
    if let Some(scope) = fresh.scope.filter(|s| !s.is_empty()) {
        grant["scope"] = serde_json::json!(scope);
    }
    let secret = vault.seal(&grant.to_string());
    if db.execute("UPDATE accounts SET secret=? WHERE id=? AND provider='microsoft' AND email=? AND client_id=? AND secret=?",
        params![secret, account.account_id, account.email, account.client_id, account.secret])? != 1 {
        return Err(SyncError::WorkspaceChanged);
    }
    Ok((fresh.access_token, secret))
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Selection {
    Inbox(i64),
    CachedFolder(i64),
}

#[derive(PartialEq, Eq)]
struct Folder {
    local_id: Option<i64>,
    remote_id: String,
    is_inbox: bool,
}

impl Folder {
    fn checked(
        local_id: Option<i64>,
        remote_id: String,
        is_inbox: bool,
    ) -> Result<Self, SyncError> {
        if !valid_id(&remote_id)
            || matches!(remote_id.as_str(), "." | "..")
            || (!is_inbox && remote_id.eq_ignore_ascii_case("inbox"))
        {
            return Err(SyncError::Account);
        }
        Ok(Self {
            local_id,
            remote_id,
            is_inbox,
        })
    }

    fn placement(&self) -> &'static str {
        if self.is_inbox { "inbox" } else { "remote" }
    }
}

fn cached_folder(db: &Connection, local_id: i64) -> Result<(i64, Folder), SyncError> {
    let (account_id, remote_id, is_inbox) = db
        .query_row(
            "SELECT f.account_id,f.remote_id,f.well_known='inbox'
             FROM remote_folders f JOIN accounts a ON a.id=f.account_id
             WHERE f.id=? AND a.provider='microsoft'",
            [local_id],
            |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)),
        )
        .optional()?
        .ok_or(SyncError::Account)?;
    Ok((
        account_id,
        Folder::checked(Some(local_id), remote_id, is_inbox)?,
    ))
}

fn inbox_folder(db: &Connection, account_id: i64) -> Result<Folder, SyncError> {
    let mut stmt = db.prepare(
        "SELECT id,remote_id FROM remote_folders WHERE account_id=? AND well_known='inbox' LIMIT 2",
    )?;
    let mut rows = stmt.query([account_id])?;
    if let Some(row) = rows.next()? {
        let folder = Folder::checked(Some(row.get(0)?), row.get(1)?, true)?;
        if rows.next()?.is_some() {
            return Err(SyncError::Account);
        }
        Ok(folder)
    } else {
        Folder::checked(None, "inbox".into(), true)
    }
}

#[derive(PartialEq, Eq)]
struct Snapshot {
    selection: Selection,
    account_id: i64,
    email: String,
    secret: String,
    client_id: String,
    data_version: i64,
    folder: Folder,
}

impl Snapshot {
    fn same_source(&self, other: &Self) -> bool {
        self.account_id == other.account_id
            && self.email == other.email
            && self.client_id == other.client_id
            && self.folder == other.folder
    }
}

fn snapshot(db: &Connection, selection: Selection) -> Result<Snapshot, SyncError> {
    // Read the change counter first so even a commit during these reads invalidates the batch.
    let data_version = db.pragma_query_value(None, "data_version", |r| r.get(0))?;
    check_schema(db)?;
    let (account_id, folder) = match selection {
        Selection::Inbox(account_id) => (account_id, inbox_folder(db, account_id)?),
        Selection::CachedFolder(local_id) => cached_folder(db, local_id)?,
    };
    let (email, secret, client_id) = db
        .query_row(
            "SELECT email,secret,client_id FROM accounts WHERE id=? AND provider='microsoft'",
            [account_id],
            |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)),
        )
        .optional()?
        .ok_or(SyncError::Account)?;
    Ok(Snapshot {
        selection,
        account_id,
        email,
        secret,
        client_id,
        data_version,
        folder,
    })
}

fn recheck(db: &Connection, selection: Selection) -> Result<Snapshot, SyncError> {
    snapshot(db, selection).map_err(|error| match error {
        SyncError::Account | SyncError::UnsupportedSchema => SyncError::WorkspaceChanged,
        other => other,
    })
}

#[derive(Deserialize)]
struct Page {
    value: Vec<serde_json::Value>,
    #[serde(rename = "@odata.nextLink")]
    next: Option<String>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct GraphMessage {
    id: String,
    from: Option<Recipient>,
    to_recipients: Vec<Recipient>,
    cc_recipients: Vec<Recipient>,
    bcc_recipients: Vec<Recipient>,
    subject: Option<String>,
    body: Body,
    received_date_time: String,
    is_read: bool,
    flag: Flag,
    has_attachments: bool,
    #[serde(default)]
    is_draft: bool,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct Recipient {
    email_address: Address,
}
#[derive(Deserialize)]
struct Address {
    address: String,
}
#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct Body {
    content_type: String,
    content: String,
}
#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct Flag {
    flag_status: FlagStatus,
}
#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
enum FlagStatus {
    NotFlagged,
    Complete,
    Flagged,
}

struct Batch {
    messages: Vec<GraphMessage>,
    pages: usize,
    more_available: bool,
}

fn valid_id(id: &str) -> bool {
    !id.is_empty() && id.len() <= 2048 && id.bytes().all(|b| b.is_ascii_graphic())
}

fn folder_route(path: &str, remote_id: &str, is_inbox: bool) -> bool {
    let folder = |path: &str| -> Option<Vec<u8>> {
        let raw = path
            .strip_prefix("/v1.0/me/mailFolders/")?
            .strip_suffix("/messages")?;
        if raw.is_empty() || raw.contains('/') {
            return None;
        }
        let mut bytes = raw.bytes();
        let mut decoded = Vec::with_capacity(raw.len());
        while let Some(byte) = bytes.next() {
            if byte == b'%' {
                let hi = char::from(bytes.next()?).to_digit(16)?;
                let lo = char::from(bytes.next()?).to_digit(16)?;
                decoded.push((hi * 16 + lo) as u8);
            } else {
                decoded.push(byte);
            }
        }
        Some(decoded)
    };
    folder(path).is_some_and(|id| {
        id == remote_id.as_bytes() || (is_inbox && id.eq_ignore_ascii_case(b"inbox"))
    })
}

fn continuation(raw: &str, remote_id: &str, is_inbox: bool) -> Result<Url, SyncError> {
    // Check raw syntax as well as the parsed URL: its normalizer tolerates backslashes,
    // strips some control characters, and can erase empty user information.
    if raw.len() > MAX_LINK_BYTES
        || !raw.starts_with("https://graph.microsoft.com/")
        || raw
            .bytes()
            .any(|b| b.is_ascii_whitespace() || b.is_ascii_control() || b == b'\\')
        || !raw
            .strip_prefix(GRAPH)
            .and_then(|tail| tail.split_once('?'))
            .is_some_and(|(path, _)| folder_route(path, remote_id, is_inbox))
    {
        return Err(SyncError::UnsafeLink);
    }
    let url = Url::parse(raw).map_err(|_| SyncError::UnsafeLink)?;
    if !folder_route(url.path(), remote_id, is_inbox)
        || url.fragment().is_some()
        || url.query().is_none_or(str::is_empty)
    {
        return Err(SyncError::UnsafeLink);
    }
    Ok(url)
}

fn walk_folder(
    remote_id: &str,
    is_inbox: bool,
    mut get: impl FnMut(Url) -> Result<Vec<u8>, SyncError>,
    mut commit: impl FnMut(Batch) -> Result<(), SyncError>,
) -> Result<(), SyncError> {
    let mut url = Url::parse(GRAPH).map_err(|_| SyncError::UnsafeLink)?;
    url.path_segments_mut()
        .map_err(|_| SyncError::UnsafeLink)?
        .extend(["v1.0", "me", "mailFolders", remote_id, "messages"]);
    url.query_pairs_mut()
        .append_pair("$top", &PAGE_SIZE.to_string())
        .append_pair("$orderby", "receivedDateTime desc")
        .append_pair("$select", "id,from,toRecipients,ccRecipients,bccRecipients,subject,body,receivedDateTime,isRead,flag,hasAttachments,isDraft");
    let mut seen_urls = HashSet::new();
    loop {
        use sha2::{Digest, Sha256};
        let fingerprint: [u8; 32] = Sha256::digest(url.as_str()).into();
        if !seen_urls.insert(fingerprint) {
            return Err(SyncError::RepeatedPage);
        }
        let bytes = get(url)?;
        if bytes.len() > MAX_PAGE_BYTES {
            return Err(SyncError::InvalidPage);
        }
        let page: Page = serde_json::from_slice(&bytes).map_err(|_| SyncError::InvalidPage)?;
        if page.value.len() > PAGE_SIZE {
            return Err(SyncError::InvalidPage);
        }
        let mut seen_ids = HashSet::new();
        let mut messages = Vec::new();
        for value in page.value {
            // A folder listing is not a delta feed; never infer deletions from it.
            if value.get("@removed").is_some() {
                return Err(SyncError::InvalidPage);
            }
            let id = value
                .get("id")
                .and_then(|id| id.as_str())
                .filter(|id| valid_id(id))
                .ok_or(SyncError::InvalidPage)?;
            if seen_ids.insert(id.to_owned()) {
                let message: GraphMessage =
                    serde_json::from_value(value).map_err(|_| SyncError::InvalidPage)?;
                if !message.body.content_type.eq_ignore_ascii_case("text")
                    || chrono::DateTime::parse_from_rfc3339(&message.received_date_time).is_err()
                {
                    return Err(SyncError::InvalidPage);
                }
                if !message.is_draft {
                    messages.push(message);
                }
            }
        }
        let next = page
            .next
            .as_deref()
            .map(|next| continuation(next, remote_id, is_inbox))
            .transpose()?;
        if next.as_ref().is_some_and(|next| {
            let digest: [u8; 32] = Sha256::digest(next.as_str()).into();
            seen_urls.contains(&digest)
        }) {
            return Err(SyncError::RepeatedPage);
        }
        commit(Batch {
            messages,
            pages: 1,
            more_available: next.is_some(),
        })?;
        match next {
            Some(next) => url = next,
            None => return Ok(()),
        }
    }
}

#[cfg(test)]
fn fetch_inbox(
    remote_id: &str,
    get: impl FnMut(Url) -> Result<Vec<u8>, SyncError>,
) -> Result<Batch, SyncError> {
    let mut collected = Batch {
        messages: Vec::new(),
        pages: 0,
        more_available: false,
    };
    let mut seen = HashSet::new();
    walk_folder(remote_id, true, get, |page| {
        collected.pages += 1;
        collected.messages.extend(
            page.messages
                .into_iter()
                .filter(|item| seen.insert(item.id.clone())),
        );
        Ok(())
    })?;
    Ok(collected)
}

// The importer emits plain addr-specs, not arbitrary RFC 5322 display strings.
// Derive the legacy trigger keys for exactly that representation.
fn address_parts(value: &str) -> Option<(&str, &str)> {
    let (local, domain) = value.rsplit_once('@')?;
    let atom = |c: char| c.is_ascii_alphanumeric() || "!#$%&'*+-/=?^_`{|}~".contains(c);
    if local
        .split('.')
        .any(|part| part.is_empty() || !part.chars().all(atom))
        || domain.trim_end_matches('.').split('.').any(|label| {
            label.is_empty()
                || label.len() > 63
                || !label
                    .bytes()
                    .all(|b| b.is_ascii_alphanumeric() || b == b'-')
        })
    {
        return None;
    }
    Some((local, domain.trim_end_matches('.')))
}

fn subject_key(value: &str) -> String {
    let normalized: String = value.nfc().collect();
    let whitespace = |c: char| c.is_whitespace() || matches!(c, '\u{001c}'..='\u{001f}');
    let mut value = normalized.trim_start_matches(whitespace);
    while let Some((head, tail)) = value.split_once(':') {
        let head = head.trim_end_matches(whitespace);
        let (prefix, suffix) = head.split_once('[').unwrap_or((head, ""));
        let valid = if head.contains('[') {
            suffix.strip_suffix(']').is_some_and(|digits| {
                !digits.is_empty() && digits.chars().all(|c| c.is_ascii_digit())
            })
        } else {
            true
        };
        if !valid
            || !["re", "fw", "fwd"]
                .iter()
                .any(|key| prefix.eq_ignore_ascii_case(key))
        {
            break;
        }
        value = tail.trim_start_matches(whitespace);
    }
    let key: String = value
        .split(whitespace)
        .filter(|s| !s.is_empty())
        .collect::<Vec<_>>()
        .join(" ")
        .case_fold()
        .collect();
    if key == "(no subject)" {
        String::new()
    } else {
        key
    }
}

fn register_keys(db: &Connection) -> rusqlite::Result<()> {
    let flags = FunctionFlags::SQLITE_DETERMINISTIC | FunctionFlags::SQLITE_INNOCUOUS;
    db.create_scalar_function("inkwell_sender_key", 1, flags, |ctx| {
        Ok(
            address_parts(ctx.get_raw(0).as_str()?).map_or_else(String::new, |(local, domain)| {
                format!(
                    "{}@{}",
                    local.to_ascii_lowercase(),
                    domain.to_ascii_lowercase()
                )
            }),
        )
    })?;
    db.create_scalar_function("inkwell_domain_key", 1, flags, |ctx| {
        Ok(address_parts(ctx.get_raw(0).as_str()?)
            .map_or_else(String::new, |(_, domain)| domain.to_ascii_lowercase()))
    })?;
    db.create_scalar_function("inkwell_subject_key", 1, flags, |ctx| {
        Ok(subject_key(ctx.get_raw(0).as_str()?))
    })
}

fn recipients(list: &[Recipient]) -> String {
    list.iter()
        .map(|r| r.email_address.address.as_str())
        .filter(|address| {
            !address.is_empty() && !address.chars().any(|c| c.is_control() || c == ',')
        })
        .collect::<Vec<_>>()
        .join(", ")
}

fn apply(db: &mut Connection, expected: &Snapshot, batch: Batch) -> Result<SyncReport, SyncError> {
    register_keys(db)?;
    let tx = db.transaction_with_behavior(TransactionBehavior::Immediate)?;
    let current = recheck(&tx, expected.selection)?;
    if current != *expected {
        return Err(SyncError::WorkspaceChanged);
    }
    let mut report = SyncReport {
        pages: batch.pages,
        more_available: batch.more_available,
        inserted: 0,
    };
    if batch.messages.is_empty() {
        return Ok(report);
    }
    // Deleted rows can leave provider jobs keyed by the old SQLite ID; never reuse it.
    let mut last_id: i64 = tx.query_row("SELECT max(0,coalesce((SELECT max(id) FROM messages),0),coalesce((SELECT max(resource_id) FROM provider_jobs WHERE resource_type='mail'),0))", [], |r| r.get(0))?;
    // Keep matching queued/in-flight/failed work and historical delete intents even
    // when the local row is gone. Match payload identity, not reusable resource IDs.
    let blocked = {
        let mut stmt = tx.prepare("SELECT payload FROM provider_jobs WHERE account_id=? AND resource_type='mail' AND (kind='delete' OR state!='done')")?;
        let candidates: HashSet<&str> = batch
            .messages
            .iter()
            .map(|message| message.id.as_str())
            .collect();
        let mut result = HashSet::new();
        let mut jobs = stmt.query([expected.account_id])?;
        while let Some(job) = jobs.next()? {
            let payload: String = job.get(0)?;
            let payload: serde_json::Value =
                serde_json::from_str(&payload).map_err(|_| SyncError::Workspace)?;
            let id = payload
                .get("remote_id")
                .and_then(|id| id.as_str())
                .filter(|id| valid_id(id))
                .ok_or(SyncError::Workspace)?;
            if candidates.contains(id) {
                result.insert(id.to_owned());
            }
        }
        result
    };
    {
        let mut insert = tx.prepare("INSERT INTO messages(id,account_id,remote_key,folder,remote_folder_id,sender,recipient,cc,bcc,subject,body,date,unread,flagged,starred)
             VALUES(?,?,?,?,?,?,?,?,?,?,?,?,?,?,?) ON CONFLICT(remote_key) DO NOTHING")?;
        let mut attachment =
            tx.prepare("INSERT INTO message_attachment_status(message_id,present) VALUES(?,1)")?;
        for message in batch.messages {
            if blocked.contains(&message.id) {
                continue;
            }
            let id = last_id.checked_add(1).ok_or(SyncError::Workspace)?;
            let sender = message
                .from
                .as_ref()
                .map(|sender| sender.email_address.address.as_str())
                .filter(|address| !address.is_empty() && !address.chars().any(char::is_control))
                .unwrap_or("(Unknown sender)");
            let flagged = matches!(message.flag.flag_status, FlagStatus::Flagged);
            let count = insert.execute(params![
                id,
                expected.account_id,
                format!("{}:graph:{}", expected.account_id, message.id),
                expected.folder.placement(),
                expected.folder.local_id,
                sender,
                recipients(&message.to_recipients),
                recipients(&message.cc_recipients),
                recipients(&message.bcc_recipients),
                message
                    .subject
                    .as_deref()
                    .filter(|s| !s.is_empty())
                    .unwrap_or("(No subject)"),
                &message.body.content,
                &message.received_date_time,
                !message.is_read,
                flagged,
                flagged,
            ])?;
            if count != 0 {
                // Graph's false value does not rule out inline-only attachments.
                if message.has_attachments {
                    attachment.execute([id])?;
                }
                last_id = id;
                report.inserted += 1;
            }
        }
    }
    tx.commit()?;
    Ok(report)
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::{Value, json};
    use std::collections::VecDeque;

    const NEXT: &str =
        "https://graph.microsoft.com/v1.0/me/mailFolders/cached-inbox/messages?$skiptoken=";

    fn snapshot(db: &Connection, account_id: i64) -> Result<Snapshot, SyncError> {
        super::snapshot(db, Selection::Inbox(account_id))
    }

    fn schema(db: &Connection) {
        db.execute_batch(r#"
            PRAGMA user_version=22;
            PRAGMA foreign_keys=ON;
            PRAGMA trusted_schema=OFF;
            CREATE TABLE accounts(id INTEGER PRIMARY KEY, email TEXT NOT NULL, secret TEXT NOT NULL, provider TEXT NOT NULL, client_id TEXT NOT NULL);
            CREATE TABLE remote_folders(id INTEGER PRIMARY KEY, account_id INTEGER NOT NULL, remote_id TEXT NOT NULL, well_known TEXT NOT NULL);
            CREATE TABLE messages(
                id INTEGER PRIMARY KEY, account_id INTEGER, remote_key TEXT UNIQUE,
                folder TEXT NOT NULL DEFAULT 'inbox', sender TEXT NOT NULL, recipient TEXT NOT NULL,
                subject TEXT NOT NULL, body TEXT NOT NULL, date TEXT NOT NULL, unread INTEGER NOT NULL DEFAULT 1,
                starred INTEGER NOT NULL DEFAULT 0, demo INTEGER NOT NULL DEFAULT 0,
                sender_key TEXT NOT NULL DEFAULT '', domain_key TEXT NOT NULL DEFAULT '', subject_key TEXT NOT NULL DEFAULT '',
                remote_folder_id INTEGER, local_folder_override INTEGER NOT NULL DEFAULT 0, html_body TEXT,
                tags TEXT NOT NULL DEFAULT '[]', draft_key TEXT UNIQUE, cc TEXT NOT NULL DEFAULT '', bcc TEXT NOT NULL DEFAULT '',
                local_destination_id INTEGER, restore_destination_id INTEGER, flagged INTEGER NOT NULL DEFAULT 0);
            CREATE TABLE provider_jobs(id INTEGER PRIMARY KEY, account_id INTEGER NOT NULL, resource_type TEXT NOT NULL,
                resource_id INTEGER NOT NULL, kind TEXT NOT NULL, payload TEXT NOT NULL, state TEXT NOT NULL);
            CREATE TABLE message_attachment_status(message_id INTEGER PRIMARY KEY REFERENCES messages(id) ON DELETE CASCADE,
                present INTEGER NOT NULL CHECK(present IN (0,1)));
            CREATE TABLE mail_sync_state(folder_id INTEGER PRIMARY KEY, next_url TEXT, delta_url TEXT);
            INSERT INTO accounts VALUES (1,'a@example.test','fixture','microsoft','client'), (2,'b@example.test','fixture','microsoft','client');
            INSERT INTO remote_folders VALUES(7,1,'cached-inbox','inbox'),(8,2,'other-inbox','inbox'),(9,1,'Ham/+==','');
            INSERT INTO mail_sync_state VALUES(7,'archive-next','archive-delta'),(9,'ham-next','ham-delta');
            CREATE TRIGGER message_collections_insert AFTER INSERT ON messages BEGIN
                UPDATE messages SET sender_key=inkwell_sender_key(NEW.sender), domain_key=inkwell_domain_key(NEW.sender),
                    subject_key=inkwell_subject_key(NEW.subject) WHERE id=NEW.id;
            END;
        "#).unwrap();
        register_keys(db).unwrap();
    }

    fn message(id: &str) -> Value {
        json!({
            "id": id, "from": {"emailAddress": {"address": "Alice@EXAMPLE.test"}},
            "toRecipients": [{"emailAddress": {"address": "a@example.test"}}],
            "ccRecipients": [], "bccRecipients": [], "subject": " Re[2] : Fwd: An Update ",
            "body": {"contentType": "text", "content": "Plain <text>"},
            "receivedDateTime": "2026-07-01T11:22:00Z", "isRead": false,
            "flag": {"flagStatus": "flagged"}, "hasAttachments": true, "isDraft": false
        })
    }

    fn fixture(pages: Vec<Value>) -> Result<Batch, SyncError> {
        let mut pages = VecDeque::from(pages);
        fetch_inbox("cached-inbox", |url| {
            assert_eq!(url.host_str(), Some("graph.microsoft.com"));
            assert_eq!(url.path(), "/v1.0/me/mailFolders/cached-inbox/messages");
            Ok(
                serde_json::to_vec(&pages.pop_front().expect("unexpected fixture request"))
                    .unwrap(),
            )
        })
    }

    #[test]
    fn inserts_only_missing_immutable_ids_and_preserves_existing_local_and_queue_state() {
        let mut db = Connection::open_in_memory().unwrap();
        schema(&db);
        db.execute_batch(r#"
            INSERT INTO messages(id,account_id,remote_key,folder,sender,recipient,subject,body,date,
                unread,starred,flagged,html_body,tags,draft_key,remote_folder_id,local_folder_override,local_destination_id,restore_destination_id)
            VALUES (41,1,'1:graph:keep','trash','Local','','Local subject','Local body','local date',0,0,0,
                'local HTML','["custom"]','draft-identity',99,1,123,456),
                (42,2,'2:graph:new/id','inbox','Other','','Other subject','Other body','other date',1,0,0,
                NULL,'[]',NULL,8,0,NULL,NULL);
            INSERT INTO message_attachment_status VALUES(41,0);
            INSERT INTO provider_jobs VALUES
                (1,1,'mail',41,'move','{"remote_id":"keep"}','pending'),
                (2,1,'mail',900,'delete','{"remote_id":"deleted"}','done'),
                (3,1,'mail',902,'delete','{"remote_id":"failed"}','failed'),
                (4,1,'mail',903,'move','{"remote_id":"running"}','running'),
                (5,1,'mail',904,'read','{"remote_id":"pending"}','pending'),
                (6,2,'mail',42,'delete','{"remote_id":"new/id"}','failed');
        "#).unwrap();
        let pages = || {
            vec![
                json!({"value": [message("keep"),message("new/id"),message("deleted")], "@odata.nextLink": format!("{NEXT}2")}),
                json!({"value": [message("new/id"),message("failed"),message("running"),message("pending")]}),
            ]
        };
        let expected = snapshot(&db, 1).unwrap();
        let first = apply(&mut db, &expected, fixture(pages()).unwrap()).unwrap();
        assert_eq!(
            first,
            SyncReport {
                inserted: 1,
                pages: 2,
                more_available: false
            }
        );
        let expected = snapshot(&db, 1).unwrap();
        assert_eq!(
            apply(&mut db, &expected, fixture(pages()).unwrap())
                .unwrap()
                .inserted,
            0
        );
        let imported: (i64, i64, String, String, String, String, bool, bool, bool) = db.query_row(
            "SELECT id,remote_folder_id,sender_key,domain_key,subject_key,body,unread,flagged,starred FROM messages WHERE remote_key='1:graph:new/id'",
            [], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?, r.get(4)?, r.get(5)?, r.get(6)?, r.get(7)?, r.get(8)?)),
        ).unwrap();
        assert_eq!(
            imported,
            (
                905,
                7,
                "alice@example.test".into(),
                "example.test".into(),
                "an update".into(),
                "Plain <text>".into(),
                true,
                true,
                true
            )
        );
        let unchanged: bool = db.query_row("SELECT count(*)=1 FROM messages WHERE id=41 AND folder='trash' AND sender='Local' AND subject='Local subject' AND body='Local body' AND date='local date' AND unread=0 AND starred=0 AND flagged=0 AND html_body='local HTML' AND tags='[\"custom\"]' AND draft_key='draft-identity' AND remote_folder_id=99 AND local_folder_override=1 AND local_destination_id=123 AND restore_destination_id=456", [], |r| r.get(0)).unwrap();
        assert!(unchanged);
        let counts: (i64,i64,i64,i64) = db.query_row("SELECT (SELECT count(*) FROM messages), (SELECT count(*) FROM provider_jobs), (SELECT sum(present) FROM message_attachment_status), (SELECT count(*) FROM mail_sync_state WHERE next_url='archive-next' AND delta_url='archive-delta')", [], |r| Ok((r.get(0)?,r.get(1)?,r.get(2)?,r.get(3)?))).unwrap();
        assert_eq!(counts, (3, 6, 1, 1));
    }

    #[test]
    fn selected_folder_backfills_its_own_placement_without_moving_or_reviving_mail() {
        let directory = tempfile::tempdir().unwrap();
        let path = directory.path().join("fixture.db");
        let mut db = Connection::open(&path).unwrap();
        schema(&db);
        db.execute_batch(r#"
            INSERT INTO messages(id,account_id,remote_key,folder,remote_folder_id,sender,recipient,subject,body,date,local_folder_override,local_destination_id)
            VALUES (10,1,'1:graph:already','inbox',7,'Local','','Local subject','Local body','local date',1,8);
            INSERT INTO provider_jobs VALUES
                (1,1,'mail',20,'delete','{"remote_id":"deleted"}','done'),
                (2,1,'mail',21,'move','{"remote_id":"moving"}','pending');
        "#).unwrap();
        assert_eq!(outlook_folder(&path, 9), Ok(1));
        assert_eq!(outlook_folder(&path, 8), Ok(2));
        let selection = Selection::CachedFolder(9);
        let expected = super::snapshot(&db, selection).unwrap();
        assert_eq!(expected.account_id, 1);
        assert!(!expected.folder.is_inbox);
        let next = "https://graph.microsoft.com/v1.0/me/mailFolders/Ham%2f%2B%3D%3D/messages?$skiptoken=a%2Bb";
        let mut urls = Vec::new();
        let mut reports = Vec::new();
        walk_folder(
            &expected.folder.remote_id,
            expected.folder.is_inbox,
            |url| {
                urls.push(url.to_string());
                Ok(if urls.len() == 1 {
                    assert_eq!(url.path(), "/v1.0/me/mailFolders/Ham%2F+==/messages");
                    json!({"value": [message("already"),message("new"),message("deleted"),message("moving")], "@odata.nextLink": next})
                } else {
                    assert_eq!(url.as_str(), next);
                    json!({"value": [message("new"),message("second")]})
                }
                .to_string()
                .into_bytes())
            },
            |batch| {
                reports.push(apply(&mut db, &expected, batch)?);
                Ok(())
            },
        ).unwrap();
        assert_eq!(
            reports,
            [
                SyncReport {
                    inserted: 1,
                    pages: 1,
                    more_available: true
                },
                SyncReport {
                    inserted: 1,
                    pages: 1,
                    more_available: false
                },
            ]
        );
        assert!(db.query_row("SELECT count(*)=2 FROM messages WHERE id>21 AND account_id=1 AND folder='remote' AND remote_folder_id=9 AND local_folder_override=0 AND remote_key IN ('1:graph:new','1:graph:second')", [], |r| r.get::<_, bool>(0)).unwrap());
        assert!(db.query_row("SELECT count(*)=1 FROM messages WHERE id=10 AND folder='inbox' AND remote_folder_id=7 AND local_folder_override=1 AND local_destination_id=8 AND body='Local body'", [], |r| r.get::<_, bool>(0)).unwrap());
        assert!(db.query_row("SELECT (SELECT count(*) FROM messages)=3 AND (SELECT count(*) FROM provider_jobs)=2 AND EXISTS (SELECT 1 FROM mail_sync_state WHERE folder_id=9 AND next_url='ham-next' AND delta_url='ham-delta')", [], |r| r.get::<_, bool>(0)).unwrap());
    }

    #[test]
    fn selected_folder_rejects_inbox_alias_and_other_folder_routes_before_apply() {
        for folder_segment in [
            "Inbox",
            "%69nbox",
            "cached-inbox",
            "other-inbox",
            "ham%2F+==",
            "Ham%252F+==",
        ] {
            let mut requests = 0;
            let result = walk_folder(
                "Ham/+==",
                false,
                |_| {
                    requests += 1;
                    let next = format!(
                        "{GRAPH}/v1.0/me/mailFolders/{folder_segment}/messages?$skiptoken=2"
                    );
                    Ok(json!({"value": [message("new")], "@odata.nextLink": next})
                        .to_string()
                        .into_bytes())
                },
                |_| panic!("applied a page with a cross-folder continuation"),
            );
            assert_eq!(result, Err(SyncError::UnsafeLink), "{folder_segment}");
            assert_eq!(requests, 1);
        }
    }

    #[test]
    fn selected_folder_requires_a_valid_cached_microsoft_folder() {
        let directory = tempfile::tempdir().unwrap();
        let path = directory.path().join("fixture.db");
        let mut db = Connection::open(&path).unwrap();
        schema(&db);
        db.execute_batch(
            "
            INSERT INTO accounts VALUES (3,'c@example.test','fixture','jmap','client');
            INSERT INTO remote_folders VALUES (11,3,'jmap-folder',''),(12,4,'orphan',''),
                (13,1,'..',''),(14,1,'Inbox',''),(15,1,'bad id','');
        ",
        )
        .unwrap();
        for id in [10, 11, 12, 13, 14, 15] {
            assert_eq!(outlook_folder(&path, id), Err(SyncError::Account));
            // Reject before opening the nonexistent fixture vault or creating an HTTP client.
            assert_eq!(
                sync_folder(&path, id, |_| panic!("unexpected progress")),
                Err(SyncError::Account)
            );
        }
        let expected = super::snapshot(&db, Selection::CachedFolder(9)).unwrap();
        Connection::open(&path)
            .unwrap()
            .execute("UPDATE remote_folders SET account_id=2 WHERE id=9", [])
            .unwrap();
        assert_eq!(
            apply(
                &mut db,
                &expected,
                fixture(vec![json!({"value": [message("late")]})]).unwrap()
            ),
            Err(SyncError::WorkspaceChanged)
        );
        assert_eq!(outlook_folder(&path, 9), Ok(2));
    }

    #[test]
    fn follows_inbox_alias_without_rewriting_cursor() {
        let mut fetched = Vec::new();
        let alias =
            "https://graph.microsoft.com/v1.0/me/mailFolders/Inbox/messages?$skiptoken=a%2Bb%3D";
        let mut committed = 0;
        walk_folder(
            "cached-inbox",
            true,
            |url| {
                fetched.push(url.to_string());
                Ok(if fetched.len() == 1 {
                    json!({"value": [], "@odata.nextLink": alias})
                } else {
                    json!({"value": []})
                }
                .to_string()
                .into_bytes())
            },
            |_| {
                committed += 1;
                Ok(())
            },
        )
        .unwrap();
        assert_eq!(fetched[1], alias);
        assert_eq!(committed, 2);
        assert!(continuation("https://graph.microsoft.com/v1.0/me/mailFolders/id%2f%2B%3D%3D/messages?$skiptoken=2", "id/+==", false).is_ok());
    }

    #[test]
    fn rejects_cross_origin_and_cross_folder_continuations_before_fetching_them() {
        for link in [
            "http://graph.microsoft.com/v1.0/me/mailFolders/cached-inbox/messages?skip=2",
            "https://graph.microsoft.com.evil.test/v1.0/me/mailFolders/cached-inbox/messages?skip=2",
            "https://graph.microsoft.com@evil.test/v1.0/me/mailFolders/cached-inbox/messages?skip=2",
            "https://@graph.microsoft.com/v1.0/me/mailFolders/cached-inbox/messages?skip=2",
            "https://graph.microsoft.com:443/v1.0/me/mailFolders/cached-inbox/messages?skip=2",
            "https://graph.microsoft.com/v1.0/me/mailFolders/other-inbox/messages?skip=2",
            "https://graph.microsoft.com/v1.0/me/mailFolders/cached-inbox/../cached-inbox/messages?skip=2",
            "https://graph.microsoft.com/v1.0/me/mailFolders/cached-inbox/messages?skip=2#fragment",
            "https://graph.microsoft.com/v1.0/me/mailFolders/cached-inbox/messages?skip=2\n",
            "/v1.0/me/mailFolders/cached-inbox/messages?skip=2",
        ] {
            assert_eq!(
                fixture(vec![json!({"value": [], "@odata.nextLink": link})]).err(),
                Some(SyncError::UnsafeLink),
                "{link}"
            );
        }
    }

    #[test]
    fn pagination_follows_all_pages_and_detects_cycles() {
        const COUNT: usize = 20;
        let pages = || {
            (1..=COUNT).map(|n| if n < COUNT { json!({"value": [message(&format!("{n}"))], "@odata.nextLink": format!("{NEXT}{n}")}) }
                else { json!({"value": [message(&format!("{n}"))]}) }).collect::<Vec<_>>()
        };
        let batch = fixture(pages()).unwrap();
        assert_eq!(batch.pages, COUNT);
        assert_eq!(batch.messages.len(), COUNT);
        assert!(!batch.more_available);
        let mut cycle = pages();
        cycle[COUNT - 1]["@odata.nextLink"] = json!(format!("{NEXT}1"));
        assert_eq!(fixture(cycle).err(), Some(SyncError::RepeatedPage));
        let mut unsafe_last = pages();
        unsafe_last[COUNT - 1]["@odata.nextLink"] = json!("https://example.test/not-graph");
        assert_eq!(fixture(unsafe_last).err(), Some(SyncError::UnsafeLink));
    }

    #[test]
    fn invalid_or_oversized_pages_are_rejected_and_folder_ids_are_escaped() {
        for page in [
            json!({}),
            json!({"value": [{"id":"too-partial"}]}),
            json!({"value": [message("valid"), {"id":"excluded", "@removed": {"reason":"deleted"}}]}),
            json!({"value": vec![message("duplicate"); PAGE_SIZE + 1]}),
            json!({"value": [],"@odata.nextLink": 4}),
        ] {
            assert_eq!(fixture(vec![page]).err(), Some(SyncError::InvalidPage));
        }
        assert_eq!(
            fetch_inbox("id/+==", |url| {
                assert_eq!(url.path(), "/v1.0/me/mailFolders/id%2F+==/messages");
                assert!(url.query_pairs().any(|(k, v)| k == "$top" && v == "25"));
                Ok(vec![b' '; MAX_PAGE_BYTES + 1])
            })
            .err(),
            Some(SyncError::InvalidPage)
        );
    }

    #[test]
    fn transaction_rolls_back_whole_batch_when_attachment_write_fails() {
        let mut db = Connection::open_in_memory().unwrap();
        schema(&db);
        db.execute_batch("CREATE TRIGGER reject_attachment BEFORE INSERT ON message_attachment_status WHEN NEW.message_id = 2 BEGIN SELECT RAISE(ABORT, 'fixture failure'); END").unwrap();
        let expected = snapshot(&db, 1).unwrap();
        assert_eq!(
            apply(
                &mut db,
                &expected,
                fixture(vec![json!({"value": [message("1"),message("2")]})]).unwrap()
            ),
            Err(SyncError::Workspace)
        );
        let count: i64 = db
            .query_row("SELECT count(*) FROM messages", [], |r| r.get(0))
            .unwrap();
        assert_eq!(count, 0);
    }

    #[test]
    fn concurrent_commit_rejects_stale_fetch_even_if_account_snapshot_matches() {
        for journal in ["DELETE", "WAL"] {
            let directory = tempfile::tempdir().unwrap();
            let path = directory.path().join("fixture.db");
            let mut db = Connection::open(&path).unwrap();
            schema(&db);
            db.pragma_update(None, "journal_mode", journal).unwrap();
            let other = Connection::open(&path).unwrap();
            let expected = snapshot(&db, 1).unwrap();
            let batch = fixture(vec![json!({"value": [message("late")]})]).unwrap();
            other
                .execute(
                    "INSERT INTO provider_jobs VALUES(1,1,'mail',101,'delete',?,'pending')",
                    [r#"{"remote_id":"late"}"#],
                )
                .unwrap();
            assert_eq!(
                apply(&mut db, &expected, batch),
                Err(SyncError::WorkspaceChanged)
            );
            let count: i64 = db
                .query_row("SELECT count(*) FROM messages", [], |r| r.get(0))
                .unwrap();
            assert_eq!(count, 0);
        }
    }

    fn fixture_vault(path: &Path) -> Vault {
        std::fs::write(
            path.join("vault.key"),
            "AAECAwQFBgcICQoLDA0ODxAREhMUFRYXGBkaGxwdHh8=",
        )
        .unwrap();
        Vault::open(path).unwrap()
    }

    #[test]
    fn expired_credentials_are_refreshed_and_kept_compatible() {
        let directory = tempfile::tempdir().unwrap();
        let vault = fixture_vault(directory.path());
        let db = Connection::open_in_memory().unwrap();
        schema(&db);
        let old = vault.seal(r#"{"access_token":"old","expires_at":0,"refresh_token":"refresh","scope":"Mail.Read","extra":true}"#);
        db.execute("UPDATE accounts SET secret=? WHERE id=1", [&old])
            .unwrap();
        let account = snapshot(&db, 1).unwrap();
        let (token, stored) =
            ensure_token(&db, &vault, &account, 100., |client, refresh, scope| {
                assert_eq!(
                    (client, refresh, scope),
                    ("client", "refresh", Some("Mail.Read"))
                );
                Ok(RefreshedToken {
                    access_token: "new".into(),
                    expires_in: 3600,
                    refresh_token: Some("rotated".into()),
                    scope: None,
                })
            })
            .unwrap();
        assert_eq!(token, "new");
        assert_eq!(snapshot(&db, 1).unwrap().secret, stored);
        let clear: Value = serde_json::from_str(&vault.unseal(&stored).unwrap()).unwrap();
        assert_eq!(
            clear,
            json!({"access_token":"new","expires_at":3700.0,"refresh_token":"rotated","scope":"Mail.Read","extra":true})
        );
        let updated = snapshot(&db, 1).unwrap();
        assert_eq!(
            ensure_token(&db, &vault, &updated, 101., |_, _, _| panic!(
                "cached grant did not require a network request"
            ))
            .unwrap()
            .0,
            "new"
        );
    }

    #[test]
    fn refresh_does_not_recreate_disconnected_accounts_or_overwrite_newer_grants() {
        let directory = tempfile::tempdir().unwrap();
        let vault = fixture_vault(directory.path());
        let db = Connection::open_in_memory().unwrap();
        schema(&db);
        let old = vault.seal(r#"{"access_token":"old","expires_at":0,"refresh_token":"refresh"}"#);
        db.execute("UPDATE accounts SET secret=? WHERE id=1", [&old])
            .unwrap();
        let account = snapshot(&db, 1).unwrap();
        assert_eq!(
            ensure_token(&db, &vault, &account, 100., |_, _, scope| {
                assert_eq!(scope, None);
                db.execute("UPDATE accounts SET secret='replacement' WHERE id=1", [])
                    .unwrap();
                Ok(RefreshedToken {
                    access_token: "new".into(),
                    expires_in: 3600,
                    refresh_token: None,
                    scope: None,
                })
            }),
            Err(SyncError::WorkspaceChanged)
        );
        assert_eq!(snapshot(&db, 1).unwrap().secret, "replacement");
        db.execute("DELETE FROM accounts WHERE id=1", []).unwrap();
        assert_eq!(
            ensure_token(&db, &vault, &account, 100., |_, _, _| Ok(RefreshedToken {
                access_token: "new".into(),
                expires_in: 3600,
                refresh_token: None,
                scope: None
            })),
            Err(SyncError::WorkspaceChanged)
        );
        assert!(matches!(snapshot(&db, 1), Err(SyncError::Account)));
    }

    #[test]
    fn missing_account_schema_and_cached_grant_fail_closed() {
        let db = Connection::open_in_memory().unwrap();
        assert!(matches!(
            snapshot(&db, 1),
            Err(SyncError::UnsupportedSchema)
        ));
        schema(&db);
        assert!(matches!(snapshot(&db, 3), Err(SyncError::Account)));
        assert!(cached_token(r#"{"expires_at":120,"access_token":"fixture"}"#, 0.0).is_err());
        assert!(cached_token(r#"{"expires_at":121,"access_token":" "}"#, 0.0).is_err());
    }
}
