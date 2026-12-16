//! Read-only Graph sync for cached Outlook folders. Native delta checkpoints are
//! committed with each imported page, independently of the legacy sync worker.

use inkwell_tauri::{SCHEMA, vault::Vault};
use reqwest::{Url, blocking::Client, redirect::Policy};
use rusqlite::{
    Connection, OpenFlags, OptionalExtension, TransactionBehavior, functions::FunctionFlags, params,
};
use serde::{Deserialize, Serialize};
use std::{
    borrow::Cow,
    collections::{HashMap, HashSet},
    fmt,
    io::Read,
    path::Path,
    time::{Duration, Instant, SystemTime, UNIX_EPOCH},
};
use unicode_casefold::UnicodeCaseFold;
use unicode_normalization::UnicodeNormalization;

const GRAPH: &str = "https://graph.microsoft.com";
const TOKEN_ENDPOINT: &str = "https://login.microsoftonline.com/common/oauth2/v2.0/token";
const MAX_TOKEN_BYTES: u64 = 128 * 1024;
const PAGE_SIZE: usize = 25;
const MAX_PAGE_BYTES: usize = 8 * 1024 * 1024;
const MAX_LINK_BYTES: usize = 16 * 1024;
const PREFER: &str =
    r#"IdType="ImmutableId", outlook.body-content-type="html", odata.maxpagesize=25"#;
const PREFER_MESSAGE_HTML: &str = r#"IdType="ImmutableId", outlook.body-content-type="html""#;
const HYDRATION_REQUEST_TIMEOUT: Duration = Duration::from_secs(6);
const HYDRATION_RETRY_DELAY: Duration = Duration::from_millis(200);
const MESSAGE_FIELDS: &str = "id,from,toRecipients,ccRecipients,bccRecipients,subject,body,receivedDateTime,isRead,flag,hasAttachments,isDraft";
const MAX_FOLDERS_PER_PASS: usize = 12;
const PASS_BUDGET: Duration = Duration::from_secs(25);
const POLL_INTERVAL: Duration = Duration::from_secs(120);
const BACKFILL_INTERVAL: Duration = Duration::from_secs(3);

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SyncError {
    Workspace,
    UnsupportedSchema,
    Account,
    Credential,
    AuthorizationUnavailable,
    Permission,
    AuthorizationStatus(u16),
    Busy,
    WorkspaceChanged,
    Graph,
    GraphStatus(u16),
    ReaderGraph,
    ReaderGraphStatus(u16),
    ReaderInvalidMessage,
    Throttled(Duration),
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
            Self::Permission => "The Outlook grant lacks the required permission. Reauthorize the account in legacy Inkwell.",
            Self::AuthorizationStatus(status) => return write!(f, "Microsoft declined credential refresh (HTTP {status}). Retry or reauthorize in legacy Inkwell."),
            Self::Busy => "The workspace is busy. Retry the Outlook import.",
            Self::WorkspaceChanged => "The workspace changed during the Outlook import. Retry to use the current state.",
            Self::Graph => "Could not read the Outlook folder from Microsoft.",
            Self::GraphStatus(status) => return write!(f, "Microsoft rejected the Outlook folder request (HTTP {status})."),
            Self::ReaderGraph => "Could not load the formatted Outlook message from Microsoft.",
            Self::ReaderGraphStatus(status) => return write!(f, "Microsoft could not load the formatted Outlook message (HTTP {status})."),
            Self::ReaderInvalidMessage => "Microsoft returned an invalid or oversized formatted Outlook message.",
            Self::Throttled(_) => "Microsoft asked Inkwell to pause Outlook sync. It will retry automatically.",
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
    pub updated: usize,
    pub pages: usize,
    /// A continuation exists for this folder's current delta round.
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

#[cfg(test)]
fn outlook_folder(path: &Path, local_id: i64) -> Result<i64, SyncError> {
    let db = workspace_reader(path)?;
    Ok(cached_folder(&db, local_id)?.0)
}

fn writer(path: &Path) -> Result<Connection, SyncError> {
    let db = Connection::open_with_flags(
        path,
        OpenFlags::SQLITE_OPEN_READ_WRITE | OpenFlags::SQLITE_OPEN_NOFOLLOW,
    )?;
    db.busy_timeout(Duration::from_secs(4))?;
    db.pragma_update(None, "foreign_keys", true)?;
    db.pragma_update(None, "trusted_schema", false)?;
    check_schema(&db)?;
    Ok(db)
}

fn graph_client() -> Result<Client, SyncError> {
    Client::builder()
        .https_only(true)
        .redirect(Policy::none())
        .no_proxy()
        .retry(reqwest::retry::never())
        .connect_timeout(Duration::from_secs(5))
        .timeout(Duration::from_secs(15))
        .build()
        .map_err(|_| SyncError::Graph)
}

#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug)]
struct Target {
    account: i64,
    selection: Selection,
}

fn targets(db: &Connection) -> Result<Vec<Target>, SyncError> {
    let mut stmt = db.prepare(
        "SELECT a.id,f.id FROM accounts a JOIN remote_folders f ON f.account_id=a.id WHERE a.provider='microsoft'
         UNION ALL
         SELECT a.id,NULL FROM accounts a WHERE a.provider='microsoft' AND NOT EXISTS (
            SELECT 1 FROM remote_folders f WHERE f.account_id=a.id AND f.well_known='inbox'
         ) ORDER BY 1,2",
    )?;
    Ok(stmt
        .query_map([], |r| {
            let account = r.get(0)?;
            let selection = r
                .get::<_, Option<i64>>(1)?
                .map_or(Selection::Inbox(account), Selection::CachedFolder);
            Ok(Target { account, selection })
        })?
        .collect::<rusqlite::Result<_>>()?)
}

#[derive(Default)]
pub struct SyncService {
    client: Option<Client>,
    due: HashMap<Target, Instant>,
    blocked_accounts: HashMap<i64, (Instant, SyncError)>,
}

pub struct SyncPass {
    pub accounts: usize,
    pub retry_after: Duration,
    pub more_available: bool,
}

impl SyncService {
    pub const IDLE: Duration = POLL_INTERVAL;

    /// Run one bounded batch on a blocking worker. A manual request advances the same checkpoints.
    pub fn run(
        &mut self,
        path: &Path,
        manual: Option<Option<i64>>,
        progress: impl FnMut(Result<SyncReport, SyncError>),
    ) -> Result<SyncPass, SyncError> {
        let reader = workspace_reader(path)?;
        let targets = targets(&reader)?;
        drop(reader);
        let plan = self.plan(&targets, manual, Instant::now())?;
        if manual.is_some() && targets.is_empty() {
            return Err(SyncError::Account);
        }
        if plan.is_empty() {
            return Ok(self.summary(&targets, Instant::now()));
        }
        let mut db = writer(path)?;
        let vault = workspace_vault(path)?;
        prepare_delta(&db)?;
        if self.client.is_none() {
            self.client = Some(graph_client()?);
        }
        let client = self
            .client
            .as_ref()
            .expect("Graph client initialized")
            .clone();
        self.run_plan(
            &plan,
            Instant::now,
            |target| sync_delta(&mut db, &vault, &client, target),
            progress,
        );
        Ok(self.summary(&targets, Instant::now()))
    }

    fn plan(
        &mut self,
        targets: &[Target],
        manual: Option<Option<i64>>,
        now: Instant,
    ) -> Result<Vec<Target>, SyncError> {
        let active: HashSet<_> = targets.iter().copied().collect();
        self.due.retain(|target, _| active.contains(target));
        self.blocked_accounts.retain(|_, (until, _)| *until > now);
        if let Some(Some(id)) = manual {
            let target = targets
                .iter()
                .find(|target| target.selection == Selection::CachedFolder(id))
                .ok_or(SyncError::Account)?;
            if let Some((_, error)) = self.blocked_accounts.get(&target.account) {
                return Err(*error);
            }
            return Ok(vec![*target]);
        }
        let force = manual.is_some();
        let mut due: Vec<_> = targets
            .iter()
            .copied()
            .filter(|target| {
                !self.blocked_accounts.contains_key(&target.account)
                    && (force || self.due.get(target).is_none_or(|until| *until <= now))
            })
            .collect();
        // Unvisited folders first, then oldest due work. Stable ties preserve workspace order.
        due.sort_by_key(|target| self.due.get(target).copied());
        due.truncate(MAX_FOLDERS_PER_PASS);
        if force && due.is_empty() {
            if let Some((_, error)) = targets
                .iter()
                .find_map(|target| self.blocked_accounts.get(&target.account))
            {
                return Err(*error);
            }
        }
        Ok(due)
    }

    fn run_plan(
        &mut self,
        plan: &[Target],
        now: impl Fn() -> Instant,
        mut sync: impl FnMut(Target) -> Result<SyncReport, SyncError>,
        mut progress: impl FnMut(Result<SyncReport, SyncError>),
    ) {
        let started = now();
        for &target in plan {
            if self.blocked_accounts.contains_key(&target.account) {
                continue;
            }
            if now().duration_since(started) >= PASS_BUDGET {
                break;
            }
            let result = sync(target);
            let finished = now();
            let delay = match result {
                Ok(report) if report.more_available => BACKFILL_INTERVAL,
                Err(SyncError::Throttled(delay)) => delay,
                _ => POLL_INTERVAL,
            };
            if let Err(
                error @ (SyncError::Credential
                | SyncError::AuthorizationUnavailable
                | SyncError::AuthorizationStatus(_)
                | SyncError::GraphStatus(401 | 403)
                | SyncError::Throttled(_)),
            ) = result
            {
                self.blocked_accounts
                    .insert(target.account, (finished + delay, error));
            }
            self.due.insert(target, finished + delay);
            progress(result);
        }
    }

    fn summary(&self, targets: &[Target], now: Instant) -> SyncPass {
        let mut next = POLL_INTERVAL;
        for target in targets {
            let remaining = self
                .due
                .get(target)
                .map_or(Duration::ZERO, |until| until.saturating_duration_since(now));
            let blocked = self
                .blocked_accounts
                .get(&target.account)
                .map_or(Duration::ZERO, |(until, _)| {
                    until.saturating_duration_since(now)
                });
            next = next.min(remaining.max(blocked));
        }
        SyncPass {
            accounts: targets
                .iter()
                .map(|target| target.account)
                .collect::<HashSet<_>>()
                .len(),
            retry_after: next.max(BACKFILL_INTERVAL),
            more_available: next <= BACKFILL_INTERVAL,
        }
    }
}

fn sync_delta(
    db: &mut Connection,
    vault: &Vault,
    client: &Client,
    target: Target,
) -> Result<SyncReport, SyncError> {
    let selection = target.selection;
    delta_step(db, selection, |db, current, url| {
        if current.account.account_id != target.account {
            return Err(SyncError::WorkspaceChanged);
        }
        let (token, secret) = authorize(db, vault, client, &current.account)?;
        let expected = recheck(db, selection)?;
        if !expected.same_source(current) || expected.account.secret != secret {
            return Err(SyncError::WorkspaceChanged);
        }
        let response = client
            .get(url)
            .bearer_auth(token)
            .header("Prefer", PREFER)
            .send()
            .map_err(|_| SyncError::Graph)?;
        let page = if response.status().is_success() {
            read_page(response)
        } else if matches!(response.status().as_u16(), 429 | 503) {
            let delay = response
                .headers()
                .get("Retry-After")
                .and_then(|v| v.to_str().ok())
                .and_then(|v| v.parse::<u64>().ok())
                .map(Duration::from_secs)
                .unwrap_or(POLL_INTERVAL);
            Err(SyncError::Throttled(
                delay.clamp(POLL_INTERVAL, Duration::from_secs(86_400)),
            ))
        } else {
            Err(SyncError::GraphStatus(response.status().as_u16()))
        };
        Ok((expected, page))
    })
}

fn authorize(
    db: &Connection,
    vault: &Vault,
    client: &Client,
    account: &Account,
) -> Result<(String, String), SyncError> {
    let now = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_err(|_| SyncError::Credential)?
        .as_secs_f64();
    ensure_token(db, vault, account, now, |client_id, refresh, scope| {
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
    })
}

fn require_permission(vault: &Vault, secret: &str, required_scope: &str) -> Result<(), SyncError> {
    let clear = vault.unseal(secret).map_err(|_| SyncError::Credential)?;
    let grant: serde_json::Value =
        serde_json::from_str(&clear).map_err(|_| SyncError::Credential)?;
    let graph_scope = format!("{GRAPH}/{required_scope}");
    if !required_scope.is_empty()
        && grant
            .get("scope")
            .and_then(|s| s.as_str())
            .is_some_and(|scope| {
                scope.split_ascii_whitespace().any(|part| {
                    part.eq_ignore_ascii_case(required_scope)
                        || part.eq_ignore_ascii_case(&graph_scope)
                })
            })
    {
        Ok(())
    } else {
        Err(SyncError::Permission)
    }
}

/// Authorize a provider operation for a connected Microsoft account, without resolving a folder.
pub(crate) fn outlook_access(
    path: &Path,
    account_id: i64,
    required_scope: &str,
) -> Result<(Client, String), String> {
    let resolve = || -> Result<_, SyncError> {
        let db = writer(path)?;
        let account = load_account(&db, account_id)?;
        let vault = workspace_vault(path)?;
        require_permission(&vault, &account.secret, required_scope)?;
        let client = graph_client()?;
        let (token, secret) = authorize(&db, &vault, &client, &account)?;
        require_permission(&vault, &secret, required_scope)?;
        check_schema(&db)?;
        let current = load_account(&db, account_id)?;
        if !current.same_identity(&account) || current.secret != secret {
            return Err(SyncError::WorkspaceChanged);
        }
        Ok((client, token))
    };
    resolve().map_err(|error| error.to_string())
}

/// Fetch only the body of an existing Outlook message. HTML remains untrusted;
/// callers must use the same isolated preview path as for other cached HTML.
pub(crate) fn hydrate_outlook_html(
    path: &Path,
    message_id: i64,
) -> Result<Option<String>, SyncError> {
    let mut db = writer(path)?;
    hydrate_message(
        &mut db,
        message_id,
        |db, account| {
            let vault = workspace_vault(path)?;
            require_mail_read(&vault, &account.secret)?;
            let client = graph_client().map_err(|_| SyncError::ReaderGraph)?;
            let (token, secret) = authorize(db, &vault, &client, account)?;
            require_mail_read(&vault, &secret)?;
            Ok((secret, (client, token)))
        },
        |(client, token), url| {
            let response = hydration_request(client, token, url)
                .send()
                .map_err(|_| SyncError::ReaderGraph)?;
            match response.status().as_u16() {
                200 => read_page(response)
                    .map(HydrationResponse::Body)
                    .map_err(|error| {
                        if error == SyncError::InvalidPage {
                            SyncError::ReaderInvalidMessage
                        } else {
                            SyncError::ReaderGraph
                        }
                    }),
                code => Ok(HydrationResponse::Status {
                    code,
                    has_retry_after: response.headers().contains_key("Retry-After"),
                }),
            }
        },
    )
}

fn require_mail_read(vault: &Vault, secret: &str) -> Result<(), SyncError> {
    match require_permission(vault, secret, "Mail.Read") {
        Err(SyncError::Permission) => require_permission(vault, secret, "Mail.ReadWrite"),
        result => result,
    }
}

struct CachedMessage {
    account: Account,
    key: String,
    html: Option<String>,
    sender: String,
}

impl CachedMessage {
    fn remote_id(&self) -> Option<&str> {
        self.key
            .strip_prefix(&format!("{}:graph:", self.account.account_id))
            .filter(|id| {
                valid_id(id)
                    && id
                        .bytes()
                        .all(|b| b.is_ascii_alphanumeric() || b"-_=+/".contains(&b))
            })
    }

    fn html(&self) -> Option<&str> {
        self.html.as_deref().filter(|html| !html.trim().is_empty())
    }
}

fn cached_message(db: &Connection, id: i64) -> Result<Option<CachedMessage>, SyncError> {
    Ok(db
        .query_row(
            "SELECT a.id,a.email,a.secret,a.client_id,m.remote_key,m.html_body,m.sender
             FROM messages m JOIN accounts a ON a.id=m.account_id
             WHERE m.id=? AND a.id>0 AND a.provider='microsoft' AND m.remote_key IS NOT NULL
             AND m.demo=0 AND m.draft_key IS NULL AND m.folder<>'drafts'",
            [id],
            |r| {
                Ok(CachedMessage {
                    account: Account {
                        account_id: r.get(0)?,
                        email: r.get(1)?,
                        secret: r.get(2)?,
                        client_id: r.get(3)?,
                    },
                    key: r.get(4)?,
                    html: r.get(5)?,
                    sender: r.get(6)?,
                })
            },
        )
        .optional()?)
}

fn recheck_message(
    db: &Connection,
    id: i64,
    expected: &CachedMessage,
    secret: &str,
) -> Result<CachedMessage, SyncError> {
    check_schema(db)?;
    cached_message(db, id)?
        .filter(|row| {
            row.account.same_identity(&expected.account)
                && row.account.secret == secret
                && row.key == expected.key
        })
        .ok_or(SyncError::WorkspaceChanged)
}

fn hydration_request(client: &Client, token: &str, url: Url) -> reqwest::blocking::RequestBuilder {
    client
        .get(url)
        .bearer_auth(token)
        .header("Prefer", PREFER_MESSAGE_HTML)
        .timeout(HYDRATION_REQUEST_TIMEOUT)
}

enum HydrationResponse {
    Body(Vec<u8>),
    Status { code: u16, has_retry_after: bool },
}

#[derive(Deserialize)]
struct HydratedMessage {
    id: String,
    body: Body,
    from: Option<Recipient>,
}

fn fetch_message_body(
    remote_id: &str,
    mut get: impl FnMut(Url) -> Result<HydrationResponse, SyncError>,
) -> Result<Option<HydratedMessage>, SyncError> {
    let mut canonical = Url::parse(GRAPH).map_err(|_| SyncError::UnsafeLink)?;
    canonical
        .path_segments_mut()
        .map_err(|_| SyncError::UnsafeLink)?
        .extend(["v1.0", "me", "messages", remote_id]);
    let mut url = canonical.clone();
    url.query_pairs_mut().append_pair("$select", "id,body,from");

    // Spend at most one transient retry and one query fallback per hydration.
    let mut retried = false;
    let bytes = loop {
        match get(url.clone()) {
            Ok(HydrationResponse::Body(bytes)) => break bytes,
            Ok(HydrationResponse::Status { code: 404, .. }) => return Ok(None),
            // Do not retry or use a fallback when Microsoft asks us to back off.
            Ok(HydrationResponse::Status {
                code,
                has_retry_after: true,
            }) => {
                return Err(SyncError::ReaderGraphStatus(code));
            }
            Err(SyncError::ReaderGraph)
            | Ok(HydrationResponse::Status {
                code: 408 | 500 | 502 | 503 | 504,
                ..
            }) if !retried => {
                retried = true;
                std::thread::sleep(HYDRATION_RETRY_DELAY);
            }
            Ok(HydrationResponse::Status {
                code: 400 | 500 | 501,
                ..
            }) if url != canonical => {
                // The bare message endpoint returns the ID with the body, unlike $value.
                url = canonical.clone();
            }
            Ok(HydrationResponse::Status { code, .. }) => {
                return Err(SyncError::ReaderGraphStatus(code));
            }
            Err(error) => return Err(error),
        }
    };

    if bytes.len() > MAX_PAGE_BYTES {
        return Err(SyncError::ReaderInvalidMessage);
    }
    let value: HydratedMessage =
        serde_json::from_slice(&bytes).map_err(|_| SyncError::ReaderInvalidMessage)?;
    if value.id != remote_id || !value.body.supported() {
        return Err(SyncError::ReaderInvalidMessage);
    }
    Ok(Some(value))
}

fn hydrate_message<T>(
    db: &mut Connection,
    id: i64,
    authorize: impl FnOnce(&Connection, &Account) -> Result<(String, T), SyncError>,
    mut get: impl FnMut(&T, Url) -> Result<HydrationResponse, SyncError>,
) -> Result<Option<String>, SyncError> {
    let Some(expected) = cached_message(db, id)? else {
        return Ok(None);
    };
    let Some(remote_id) = expected.remote_id() else {
        return Ok(None);
    };
    if let Some(html) = expected.html() {
        return Ok(Some(html.into()));
    }
    let (secret, transport) = authorize(db, &expected.account)?;
    let current = recheck_message(db, id, &expected, &secret)?;
    if let Some(html) = current.html() {
        return Ok(Some(html.into()));
    }
    let Some(message) = fetch_message_body(remote_id, |url| get(&transport, url))? else {
        return Ok(None);
    };
    let tx = db.transaction_with_behavior(TransactionBehavior::Immediate)?;
    let current = recheck_message(&tx, id, &expected, &secret)?;
    if current.sender == expected.sender
        && let Some(sender) = enrich_sender(&current.sender, message.from.as_ref())
    {
        register_keys(&tx)?;
        if tx.execute(
            "UPDATE messages SET sender=? WHERE id=? AND account_id=? AND remote_key=? AND sender=?",
            params![sender, id, current.account.account_id, current.key, current.sender],
        )? != 1 {
            return Err(SyncError::WorkspaceChanged);
        }
    }
    let mut html = current.html().map(str::to_owned);
    // Do not rewrite plain text, flags, folders, attachment hints, or provider jobs.
    if html.is_none()
        && let Some(fetched) = message.body.html()
    {
        if tx.execute(
            "UPDATE messages SET html_body=? WHERE id=? AND account_id=? AND remote_key=? AND html_body IS ?",
            params![fetched, id, current.account.account_id, current.key, current.html],
        )? != 1 {
            return Err(SyncError::WorkspaceChanged);
        }
        html = Some(message.body.content);
    }
    tx.commit()?;
    Ok(html)
}

fn workspace_vault(path: &Path) -> Result<Vault, SyncError> {
    Vault::open(path.parent().ok_or(SyncError::Credential)?).map_err(|_| SyncError::Credential)
}

fn read_page(response: reqwest::blocking::Response) -> Result<Vec<u8>, SyncError> {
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
    account: &Account,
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

#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug)]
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
struct Account {
    account_id: i64,
    email: String,
    secret: String,
    client_id: String,
}

impl Account {
    fn same_identity(&self, other: &Self) -> bool {
        self.account_id == other.account_id
            && self.email == other.email
            && self.client_id == other.client_id
    }
}

fn load_account(db: &Connection, account_id: i64) -> Result<Account, SyncError> {
    db.query_row(
        "SELECT email,secret,client_id FROM accounts WHERE id=? AND provider='microsoft'",
        [account_id],
        |r| {
            Ok(Account {
                account_id,
                email: r.get(0)?,
                secret: r.get(1)?,
                client_id: r.get(2)?,
            })
        },
    )
    .optional()?
    .ok_or(SyncError::Account)
}

#[derive(PartialEq, Eq)]
struct Snapshot {
    selection: Selection,
    account: Account,
    data_version: i64,
    folder: Folder,
}

impl Snapshot {
    fn same_source(&self, other: &Self) -> bool {
        self.account.same_identity(&other.account) && self.folder == other.folder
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
    Ok(Snapshot {
        selection,
        account: load_account(db, account_id)?,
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
    #[serde(skip)]
    reads: Vec<(String, bool)>,
    value: Vec<serde_json::Value>,
    #[serde(rename = "@odata.nextLink")]
    next: Option<String>,
    #[serde(rename = "@odata.deltaLink")]
    delta: Option<String>,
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
    name: Option<String>,
}
#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct Body {
    content_type: String,
    content: String,
}

impl Body {
    fn supported(&self) -> bool {
        self.content_type.eq_ignore_ascii_case("text")
            || self.content_type.eq_ignore_ascii_case("html")
    }

    fn html(&self) -> Option<&str> {
        (self.content_type.eq_ignore_ascii_case("html") && !self.content.trim().is_empty())
            .then_some(self.content.as_str())
    }

    fn plain(&self) -> Cow<'_, str> {
        if self.content_type.eq_ignore_ascii_case("html") {
            Cow::Owned(plain_from_html(&self.content))
        } else {
            Cow::Borrowed(&self.content)
        }
    }
}

// Best-effort text for the plain reader/search, never HTML sanitization. Graph
// response size bounds the input; this scan is linear and performs no I/O.
fn plain_from_html(mut html: &str) -> String {
    let mut plain = String::new();
    let mut raw = None;
    let mut separator = None;
    while !html.is_empty() {
        if let Some(name) = raw {
            let Some(start) = html.find('<') else { break };
            html = &html[start..];
            if !html.starts_with("</") || !tag_name(&html[2..]).eq_ignore_ascii_case(name) {
                html = &html[1..];
                continue;
            }
        } else if let Some(comment) = html.strip_prefix("<!--") {
            let Some((_, rest)) = comment.split_once("-->") else {
                break;
            };
            html = rest;
            continue;
        }
        if let Some(tag) = html.strip_prefix('<') {
            let name = tag_name(tag.strip_prefix('/').unwrap_or(tag));
            if !name.is_empty() || tag.starts_with('!') || tag.starts_with('?') {
                let Some(end) = tag_end(tag) else { break };
                html = &tag[end + 1..];
                if raw.is_some() {
                    raw = None;
                } else if !tag.starts_with('/') {
                    raw = ["script", "style", "head", "title", "template", "noscript"]
                        .into_iter()
                        .find(|hidden| name.eq_ignore_ascii_case(hidden));
                }
                if [
                    "br",
                    "p",
                    "div",
                    "li",
                    "tr",
                    "hr",
                    "section",
                    "article",
                    "blockquote",
                    "pre",
                    "h1",
                    "h2",
                    "h3",
                    "h4",
                    "h5",
                    "h6",
                ]
                .iter()
                .any(|block| name.eq_ignore_ascii_case(block))
                {
                    separator = Some('\n');
                } else if ["td", "th"]
                    .iter()
                    .any(|cell| name.eq_ignore_ascii_case(cell))
                {
                    separator = separator.or(Some(' '));
                }
                continue;
            }
        }
        let (c, len) = entity(html).unwrap_or_else(|| {
            let c = html.chars().next().unwrap();
            (c, c.len_utf8())
        });
        html = &html[len..];
        if c.is_whitespace() {
            separator = separator.or(Some(' '));
        } else if !c.is_control() {
            if let Some(space) = separator.take().filter(|_| !plain.is_empty()) {
                plain.push(space);
            }
            plain.push(c);
        }
    }
    plain
}

fn tag_name(tag: &str) -> &str {
    if !tag.as_bytes().first().is_some_and(u8::is_ascii_alphabetic) {
        return "";
    }
    let end = tag
        .find(|c: char| c.is_ascii_whitespace() || matches!(c, '>' | '/' | '<'))
        .unwrap_or(tag.len());
    &tag[..end]
}

fn tag_end(tag: &str) -> Option<usize> {
    let mut quote = None;
    for (i, byte) in tag.bytes().enumerate() {
        match (quote, byte) {
            (None, b'>') => return Some(i),
            (None, b'\'' | b'"') => quote = Some(byte),
            (Some(q), b) if q == b => quote = None,
            _ => (),
        }
    }
    None
}

fn entity(text: &str) -> Option<(char, usize)> {
    let text = text.strip_prefix('&')?;
    let end = text.bytes().take(16).position(|b| b == b';')?;
    let name = &text[..end];
    let c = match name {
        "amp" | "AMP" => '&',
        "lt" | "LT" => '<',
        "gt" | "GT" => '>',
        "quot" | "QUOT" => '"',
        "apos" => '\'',
        "nbsp" | "ensp" | "emsp" => ' ',
        "copy" => '\u{a9}',
        "reg" => '\u{ae}',
        "trade" => '\u{2122}',
        "bull" => '\u{2022}',
        "hellip" => '\u{2026}',
        "ndash" => '\u{2013}',
        "mdash" => '\u{2014}',
        "lsquo" => '\u{2018}',
        "rsquo" => '\u{2019}',
        "ldquo" => '\u{201c}',
        "rdquo" => '\u{201d}',
        _ => {
            let number = name.strip_prefix('#')?;
            let number = match number.strip_prefix(['x', 'X']) {
                Some(hex) => u32::from_str_radix(hex, 16),
                None => number.parse(),
            }
            .ok()?;
            char::from_u32(number)?
        }
    };
    Some((c, end + 2))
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

fn folder_route(path: &str, remote_id: &str, is_inbox: bool, delta: bool) -> bool {
    let folder = |path: &str| -> Option<Vec<u8>> {
        let path = path.strip_suffix(if delta {
            "/messages/delta"
        } else {
            "/messages"
        })?;
        // Graph emits both slash IDs and OData's mailFolders('id') spelling.
        let (prefix, id) = path.split_at_checked("/v1.0/me/mailFolders".len())?;
        if !prefix.eq_ignore_ascii_case("/v1.0/me/mailFolders") {
            return None;
        }
        let raw = id.strip_prefix('/').or_else(|| {
            delta
                .then(|| id.strip_prefix("('")?.strip_suffix("')"))
                .flatten()
        })?;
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

fn continuation(raw: &str, remote_id: &str, is_inbox: bool, delta: bool) -> Result<Url, SyncError> {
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
            .is_some_and(|(path, _)| folder_route(path, remote_id, is_inbox, delta))
    {
        return Err(SyncError::UnsafeLink);
    }
    let url = Url::parse(raw).map_err(|_| SyncError::UnsafeLink)?;
    if !folder_route(url.path(), remote_id, is_inbox, delta)
        || url.fragment().is_some()
        || url.query().is_none_or(str::is_empty)
    {
        return Err(SyncError::UnsafeLink);
    }
    Ok(url)
}

fn start_url(remote_id: &str, delta: bool) -> Result<Url, SyncError> {
    let mut url = Url::parse(GRAPH).map_err(|_| SyncError::UnsafeLink)?;
    let mut segments = url.path_segments_mut().map_err(|_| SyncError::UnsafeLink)?;
    segments.extend(["v1.0", "me", "mailFolders", remote_id, "messages"]);
    if delta {
        segments.push("delta");
    }
    drop(segments);
    url.query_pairs_mut()
        .append_pair("$orderby", "receivedDateTime desc")
        .append_pair("$select", MESSAGE_FIELDS);
    url.query_pairs_mut()
        .append_pair("$top", &PAGE_SIZE.to_string());
    Ok(url)
}

fn parse_page(bytes: &[u8], delta: bool) -> Result<(Page, Vec<GraphMessage>), SyncError> {
    if bytes.len() > MAX_PAGE_BYTES {
        return Err(SyncError::InvalidPage);
    }
    let mut page: Page = serde_json::from_slice(bytes).map_err(|_| SyncError::InvalidPage)?;
    if page.value.len() > PAGE_SIZE {
        return Err(SyncError::InvalidPage);
    }
    let mut seen = HashSet::new();
    let mut messages = Vec::new();
    for value in std::mem::take(&mut page.value) {
        let id = value
            .get("id")
            .and_then(|id| id.as_str())
            .filter(|id| valid_id(id))
            .ok_or(SyncError::InvalidPage)?;
        // Provider removals are not local delete intents. Preserve cached messages.
        if value.get("@removed").is_some() {
            if !delta {
                return Err(SyncError::InvalidPage);
            }
            continue;
        }
        // Drafts can have unfinished addresses or missing bodies. They are not imported.
        if value.get("isDraft").and_then(|v| v.as_bool()) == Some(true) {
            continue;
        }
        // Graph emits sparse read-state notifications alongside full delta items.
        if delta
            && let Some(read) = value.get("isRead").and_then(|v| v.as_bool())
            && value.as_object().is_some_and(|fields| {
                fields
                    .keys()
                    .all(|k| k.starts_with('@') || k == "id" || k == "isRead")
            })
        {
            page.reads.push((id.to_owned(), read));
            continue;
        }
        if seen.insert(id.to_owned()) {
            let message: GraphMessage =
                serde_json::from_value(value).map_err(|_| SyncError::InvalidPage)?;
            if !message.body.supported()
                || chrono::DateTime::parse_from_rfc3339(&message.received_date_time).is_err()
            {
                return Err(SyncError::InvalidPage);
            }
            if !message.is_draft {
                messages.push(message);
            }
        }
    }
    Ok((page, messages))
}

fn prepare_delta(db: &Connection) -> Result<(), SyncError> {
    db.execute_batch(
        "CREATE TABLE IF NOT EXISTS native_outlook_delta (
        account_id INTEGER NOT NULL REFERENCES accounts(id) ON DELETE CASCADE,
        email TEXT NOT NULL, client_id TEXT NOT NULL, remote_id TEXT NOT NULL,
        url TEXT NOT NULL, history BLOB NOT NULL,
        PRIMARY KEY(account_id,email,client_id,remote_id)
    ) WITHOUT ROWID",
    )?;
    Ok(())
}

fn delta_step(
    db: &mut Connection,
    selection: Selection,
    fetch: impl FnOnce(
        &Connection,
        &Snapshot,
        Url,
    ) -> Result<(Snapshot, Result<Vec<u8>, SyncError>), SyncError>,
) -> Result<SyncReport, SyncError> {
    use sha2::{Digest, Sha256};
    const HISTORY_BYTES: usize = 16 * 32;
    let current = snapshot(db, selection)?;
    let folder = &current.folder;
    let key = params![
        current.account.account_id,
        current.account.email,
        current.account.client_id,
        folder.remote_id
    ];
    let saved: Option<(String, Vec<u8>)> = db.query_row(
        "SELECT url,history FROM native_outlook_delta WHERE account_id=? AND email=? AND client_id=? AND remote_id=?",
        key, |r| Ok((r.get(0)?, r.get(1)?)),
    ).optional()?;
    let (url, mut history) = match saved.as_ref() {
        Some((url, history)) if history.len() <= HISTORY_BYTES && history.len() % 32 == 0 => (
            continuation(url, &folder.remote_id, folder.is_inbox, true)?,
            history.clone(),
        ),
        Some(_) => return Err(SyncError::InvalidPage),
        None => (start_url(&folder.remote_id, true)?, Vec::new()),
    };
    let digest: [u8; 32] = Sha256::digest(url.as_str()).into();
    let (expected, result) = fetch(db, &current, url)?;
    let bytes = match result {
        Err(SyncError::GraphStatus(410)) if saved.is_some() => {
            let tx = db.transaction_with_behavior(TransactionBehavior::Immediate)?;
            if recheck(&tx, selection)? != expected {
                return Err(SyncError::WorkspaceChanged);
            }
            // Graph invalidated the cursor; rebuild on the next turn without deleting local mail.
            tx.execute("DELETE FROM native_outlook_delta WHERE account_id=? AND email=? AND client_id=? AND remote_id=?", key)?;
            tx.commit()?;
            return Ok(SyncReport {
                more_available: true,
                ..SyncReport::default()
            });
        }
        result => result?,
    };
    let (page, messages) = parse_page(&bytes, true)?;
    let (next, more_available) = match (page.next, page.delta) {
        (Some(next), None) => (next, true),
        (None, Some(delta)) => (delta, false),
        _ => return Err(SyncError::InvalidPage),
    };
    let next = continuation(&next, &folder.remote_id, folder.is_inbox, true)?;
    if more_available {
        let next_digest: [u8; 32] = Sha256::digest(next.as_str()).into();
        if next_digest == digest || history.chunks_exact(32).any(|prior| prior == next_digest) {
            return Err(SyncError::RepeatedPage);
        }
        if history.len() == HISTORY_BYTES {
            history.drain(..32);
        }
        history.extend_from_slice(&digest);
    } else {
        history.clear();
    }
    apply_page(
        db,
        &expected,
        Batch {
            messages,
            pages: 1,
            more_available,
        },
        Some((&next, &history, &page.reads)),
    )
}

#[cfg(test)]
fn walk_folder(
    remote_id: &str,
    is_inbox: bool,
    mut get: impl FnMut(Url) -> Result<Vec<u8>, SyncError>,
    mut commit: impl FnMut(Batch) -> Result<(), SyncError>,
) -> Result<(), SyncError> {
    let mut url = start_url(remote_id, false)?;
    let mut seen_urls = HashSet::new();
    loop {
        use sha2::{Digest, Sha256};
        let fingerprint: [u8; 32] = Sha256::digest(url.as_str()).into();
        if !seen_urls.insert(fingerprint) {
            return Err(SyncError::RepeatedPage);
        }
        let (page, messages) = parse_page(&get(url)?, false)?;
        let next = page
            .next
            .as_deref()
            .map(|next| continuation(next, remote_id, is_inbox, false))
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

// Derive the same trigger keys for a plain addr-spec and an importer-formatted sender.
fn sender_address_parts(value: &str) -> Option<(&str, &str)> {
    match value.split_once(" <") {
        Some((_, address)) => address_parts(address.strip_suffix('>')?),
        None => address_parts(value),
    }
}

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
        Ok(sender_address_parts(ctx.get_raw(0).as_str()?).map_or_else(
            String::new,
            |(local, domain)| {
                format!(
                    "{}@{}",
                    local.to_ascii_lowercase(),
                    domain.to_ascii_lowercase()
                )
            },
        ))
    })?;
    db.create_scalar_function("inkwell_domain_key", 1, flags, |ctx| {
        Ok(sender_address_parts(ctx.get_raw(0).as_str()?)
            .map_or_else(String::new, |(_, domain)| domain.to_ascii_lowercase()))
    })?;
    db.create_scalar_function("inkwell_subject_key", 1, flags, |ctx| {
        Ok(subject_key(ctx.get_raw(0).as_str()?))
    })
}

fn display_sender(from: Option<&Recipient>) -> Cow<'_, str> {
    let Some(from) = from else {
        return Cow::Borrowed("(Unknown sender)");
    };
    let Address { address, name } = &from.email_address;
    if address.is_empty()
        || address
            .chars()
            .any(|c| c.is_control() || matches!(c, '<' | '>'))
    {
        return Cow::Borrowed("(Unknown sender)");
    }
    sender_with_name(address, name.as_deref()).map_or(Cow::Borrowed(address), Cow::Owned)
}

fn enrich_sender(cached: &str, from: Option<&Recipient>) -> Option<String> {
    let from = &from?.email_address;
    if !same_sender_address(cached, &from.address) {
        return None;
    }
    sender_with_name(cached, from.name.as_deref())
}

fn same_sender_address(cached: &str, remote: &str) -> bool {
    address_parts(cached)
        .zip(address_parts(remote))
        .is_some_and(
            |((cached_local, cached_domain), (remote_local, remote_domain))| {
                cached_local.eq_ignore_ascii_case(remote_local)
                    && cached_domain.eq_ignore_ascii_case(remote_domain)
            },
        )
}

fn sender_with_name(address: &str, name: Option<&str>) -> Option<String> {
    address_parts(address)?;
    let name = name
        .filter(|name| {
            !name
                .chars()
                .any(|c| c.is_control() || matches!(c, '<' | '>'))
        })
        .map(str::trim)
        .filter(|name| !name.is_empty() && !name.eq_ignore_ascii_case(address))?;
    let name = if name.contains([',', ';', ':', '"', '\\', '@', '(', ')', '[', ']']) {
        Cow::Owned(format!(
            "\"{}\"",
            name.replace('\\', "\\\\").replace('"', "\\\"")
        ))
    } else {
        Cow::Borrowed(name)
    };
    Some(format!("{name} <{address}>"))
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

#[cfg(test)]
fn apply(db: &mut Connection, expected: &Snapshot, batch: Batch) -> Result<SyncReport, SyncError> {
    apply_page(db, expected, batch, None)
}

fn apply_page(
    db: &mut Connection,
    expected: &Snapshot,
    batch: Batch,
    checkpoint: Option<(&Url, &[u8], &[(String, bool)])>,
) -> Result<SyncReport, SyncError> {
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
        updated: 0,
    };
    let reads = checkpoint.map_or(&[][..], |(_, _, reads)| reads);
    if let Some((next, history, _)) = checkpoint {
        tx.execute("INSERT INTO native_outlook_delta(account_id,email,client_id,remote_id,url,history) VALUES (?,?,?,?,?,?)
                    ON CONFLICT(account_id,email,client_id,remote_id) DO UPDATE SET url=excluded.url, history=excluded.history",
            params![expected.account.account_id, expected.account.email, expected.account.client_id, expected.folder.remote_id, next.as_str(), history])?;
    }
    if batch.messages.is_empty() && reads.is_empty() {
        tx.commit()?;
        return Ok(report);
    }
    // Deleted rows can leave provider jobs keyed by the old SQLite ID; never reuse it.
    let mut last_id: i64 = tx.query_row("SELECT max(0,coalesce((SELECT max(id) FROM messages),0),coalesce((SELECT max(resource_id) FROM provider_jobs WHERE resource_type='mail'),0))", [], |r| r.get(0))?;
    let before_insert = last_id;
    // Keep matching queued/in-flight/failed work and historical delete intents even
    // when the local row is gone. Match payload identity, not reusable resource IDs.
    let blocked = {
        let mut stmt = tx.prepare("SELECT payload FROM provider_jobs WHERE account_id=? AND resource_type='mail' AND (kind='delete' OR state!='done')")?;
        let candidates: HashSet<&str> = batch
            .messages
            .iter()
            .map(|message| message.id.as_str())
            .chain(reads.iter().map(|(id, _)| id.as_str()))
            .collect();
        let mut result = HashSet::new();
        let mut jobs = stmt.query([expected.account.account_id])?;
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
        let mut insert = tx.prepare("INSERT INTO messages(id,account_id,remote_key,folder,remote_folder_id,sender,recipient,cc,bcc,subject,body,html_body,date,unread,flagged,starred)
             VALUES(?,?,?,?,?,?,?,?,?,?,?,?,?,?,?,?) ON CONFLICT(remote_key) DO NOTHING")?;
        let mut attachment =
            tx.prepare("INSERT INTO message_attachment_status(message_id,present) VALUES(?,1)")?;
        let mut cached_sender = tx.prepare(
            "SELECT sender FROM messages WHERE remote_key=? AND account_id=?
             AND demo=0 AND draft_key IS NULL AND folder<>'drafts'",
        )?;
        let mut update_sender = tx.prepare(
            "UPDATE messages SET sender=? WHERE remote_key=? AND account_id=? AND sender=?",
        )?;
        for message in batch.messages {
            if blocked.contains(&message.id) {
                continue;
            }
            let account_id = expected.account.account_id;
            let key = format!("{account_id}:graph:{}", message.id);
            let cached: Option<String> = cached_sender
                .query_row(params![key, account_id], |r| r.get(0))
                .optional()?;
            if let Some(cached) = cached {
                // A delta item for an existing row may supply a missing name, not
                // replace locally cached message state or provider action intent.
                if let Some(sender) = enrich_sender(&cached, message.from.as_ref()) {
                    update_sender.execute(params![sender, key, account_id, cached])?;
                }
                continue;
            }
            let id = last_id.checked_add(1).ok_or(SyncError::Workspace)?;
            let sender = display_sender(message.from.as_ref());
            let flagged = matches!(message.flag.flag_status, FlagStatus::Flagged);
            let count = insert.execute(params![
                id,
                account_id,
                key,
                expected.folder.placement(),
                expected.folder.local_id,
                sender.as_ref(),
                recipients(&message.to_recipients),
                recipients(&message.cc_recipients),
                recipients(&message.bcc_recipients),
                message
                    .subject
                    .as_deref()
                    .filter(|s| !s.is_empty())
                    .unwrap_or("(No subject)"),
                message.body.plain().as_ref(),
                message.body.html(),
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
    for (id, read) in reads {
        if blocked.contains(id) {
            continue;
        }
        let account = expected.account.account_id;
        report.updated += tx.execute("UPDATE messages SET unread=?1 WHERE remote_key=?2 AND account_id=?3 AND unread!=?1 AND draft_key IS NULL AND demo=0 AND folder!='drafts' AND NOT EXISTS(SELECT 1 FROM provider_jobs j WHERE j.resource_type='mail' AND j.resource_id=messages.id AND j.state NOT IN ('done','cancelled'))",params![!*read,format!("{account}:graph:{id}"),account])?;
    }
    if last_id > before_insert && expected.folder.placement() == "inbox" {
        crate::mail_rules::enqueue(&tx, &expected.account.email, before_insert + 1, last_id)?;
    }
    tx.commit()?;
    Ok(report)
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::{Value, json};
    use std::collections::VecDeque;

    #[test]
    fn sparse_read_changes_and_incomplete_drafts_do_not_block_delta() {
        let mut db = Connection::open_in_memory().unwrap();
        schema(&db);
        prepare_delta(&db).unwrap();
        let selection = Selection::Inbox(1);
        let delta =
            format!("{GRAPH}/v1.0/me/mailFolders/cached-inbox/messages/delta?$deltatoken=next");
        let page = json!({"value":[message("first"),message("pending"),
            {"id":"unfinished","isDraft":true,"from":{"emailAddress":{}}},
            {"id":"first","@odata.type":"#microsoft.graph.message","isRead":true},
            {"id":"unknown","isRead":true}],"@odata.deltaLink":delta});
        let report = fixture_delta(&mut db, selection, |_| {}, Ok(page)).unwrap();
        assert_eq!((report.inserted, report.updated), (2, 1));
        db.execute_batch(r#"INSERT INTO provider_jobs VALUES(1,1,'mail',2,'read','{"remote_id":"pending"}','pending')"#).unwrap();
        let report=fixture_delta(&mut db,selection, |url|assert_eq!(url.as_str(),delta),Ok(json!({"value":[{"id":"first","isRead":false},{"id":"pending","isRead":true}],"@odata.deltaLink":delta}))).unwrap();
        assert_eq!((report.inserted, report.updated), (0, 1));
        assert_eq!(
            db.query_row("SELECT sum(unread) FROM messages", [], |r| r
                .get::<_, i64>(0))
                .unwrap(),
            2
        );
        assert!(parse_page(br#"{"value":[{"id":"x","isRead":"bad"}]}"#, true).is_err());
    }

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
            CREATE TRIGGER message_collections_update AFTER UPDATE OF sender,subject ON messages BEGIN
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

    #[test]
    fn html_import_caches_markup_and_inert_plain_text() {
        let mut db = Connection::open_in_memory().unwrap();
        schema(&db);
        let expected = snapshot(&db, 1).unwrap();
        let html = concat!(
            "<!doctype html><head><style>hidden css</style></head><body><!-- hidden -->",
            "<p>Hello &amp; <b>world</b><br>Second&nbsp;line &lt;3 &#x1f642;</p>",
            "<script>if (1 < 2) hidden()</script><table><tr><td>One<td>Two</table>",
            "<img src='https://example.test/tracker?q=>'> More</body>"
        );
        let mut rich = message("rich");
        rich["body"] = json!({"contentType": "HTML", "content": html});
        let batch = fixture(vec![json!({"value": [rich, message("text")]})]).unwrap();
        let report = apply(&mut db, &expected, batch).unwrap();
        assert_eq!(report.inserted, 2);
        let cached = |key: &str| -> (String, Option<String>) {
            db.query_row(
                "SELECT body,html_body FROM messages WHERE remote_key=?",
                [key],
                |r| Ok((r.get(0)?, r.get(1)?)),
            )
            .unwrap()
        };
        assert_eq!(
            cached("1:graph:rich"),
            (
                "Hello & world\nSecond line <3 \u{1f642}\nOne Two More".into(),
                Some(html.into())
            )
        );
        assert_eq!(cached("1:graph:text"), ("Plain <text>".into(), None));
        assert!(PREFER.contains(r#"outlook.body-content-type="html""#));
    }

    #[test]
    fn corpus_sized_html_round_trips_unchanged_through_ingest_and_hydration() {
        let html = format!("<p>{}tail</p>", "x".repeat(605_590 - 11));
        assert_eq!(html.len(), 605_590);
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("fixture.db");
        let mut db = Connection::open(&path).unwrap();
        hydrate_fixture(&db);
        prepare_delta(&db).unwrap();
        let folder = Selection::Inbox(1);
        let route = format!("{GRAPH}/v1.0/me/mailFolders/cached-inbox/messages/delta");
        let delta = format!("{route}?$deltatoken=last-good");
        let mut rich = message("large-html");
        rich["body"] = json!({"contentType": "html", "content": html});
        let report = fixture_delta(
            &mut db,
            folder,
            |_| {},
            Ok(json!({"value": [rich], "@odata.deltaLink": delta})),
        )
        .unwrap();
        assert_eq!(report.inserted, 1);

        // A legal message count can still exceed the aggregate response cap.
        let oversized: Vec<_> = (0..14)
            .map(|i| {
                let mut item = rich.clone();
                item["id"] = json!(format!("oversized-{i}"));
                item
            })
            .collect();
        let response = json!({"value": oversized, "@odata.deltaLink": format!("{route}?$deltatoken=oversized")});
        assert_eq!(
            fixture_delta(
                &mut db,
                folder,
                |url| assert_eq!(url.as_str(), delta),
                Ok(response)
            ),
            Err(SyncError::InvalidPage)
        );
        let (count, checkpoint): (u32, String) = db.query_row(
            "SELECT (SELECT count(*) FROM messages), url FROM native_outlook_delta WHERE account_id=1",
            [], |r| Ok((r.get(0)?, r.get(1)?)),
        ).unwrap();
        assert_eq!((count, checkpoint), (3, delta));
        assert_eq!(
            hydrate_message(&mut db, 7, fixture_authorization, |_, _| {
                Ok(hydrated_response("msg/+==", "html", &html))
            })
            .unwrap()
            .as_deref(),
            Some(html.as_str())
        );
        let reader = inkwell_tauri::Workspace::open(&path).unwrap();
        for id in [7, 9] {
            assert_eq!(
                reader.message(id).unwrap().html_body.as_deref(),
                Some(html.as_str())
            );
            assert_eq!(hydrate_outlook_html(&path, id), Ok(Some(html.clone())));
            assert!(!reader.message(id).unwrap().allow_remote_images);
            inkwell_tauri::Workspace::set_remote_images(&path, id, &html, true).unwrap();
            assert!(reader.message(id).unwrap().allow_remote_images);
        }
    }

    fn hydrate_fixture(db: &Connection) {
        schema(db);
        db.execute_batch("INSERT INTO messages(id,account_id,remote_key,sender,recipient,subject,body,date,folder,unread,starred,tags)
            VALUES(7,1,'1:graph:msg/+==','Original','','Subject','Useful plain text','date','trash',0,1,'[1]'),
                  (8,2,'2:graph:msg/+==','Other','','Subject','Other plain text','date','inbox',1,0,'[]');
            INSERT INTO provider_jobs VALUES(1,1,'mail',7,'move','{\"remote_id\":\"msg/+==\"}','pending');").unwrap();
    }

    fn fixture_authorization(_: &Connection, account: &Account) -> Result<(String, ()), SyncError> {
        assert_eq!(account.account_id, 1);
        Ok((account.secret.clone(), ()))
    }

    fn hydrated_response(id: &str, content_type: &str, content: &str) -> HydrationResponse {
        HydrationResponse::Body(
            serde_json::to_vec(
                &json!({"id": id, "body": {"contentType": content_type, "content": content}}),
            )
            .unwrap(),
        )
    }

    fn hydration_status(code: u16) -> HydrationResponse {
        HydrationResponse::Status {
            code,
            has_retry_after: false,
        }
    }

    #[test]
    fn hydrate_retries_500_then_uses_canonical_graph_url_for_the_same_immutable_id() {
        let client = graph_client().unwrap();
        let mut db = Connection::open_in_memory().unwrap();
        hydrate_fixture(&db);
        let html = "<p>Canonical HTML</p>";
        let mut responses = VecDeque::from([
            hydration_status(500),
            hydration_status(500),
            hydrated_response("msg/+==", "html", html),
        ]);
        let mut requests = Vec::new();
        assert_eq!(
            hydrate_message(&mut db, 7, fixture_authorization, |_, url| {
                // Build the actual request without sending it or opening a vault.
                let request = hydration_request(&client, "mock-token", url)
                    .build()
                    .unwrap();
                assert_eq!(request.method(), reqwest::Method::GET);
                assert_eq!(
                    request.headers()["Prefer"],
                    "IdType=\"ImmutableId\", outlook.body-content-type=\"html\""
                );
                assert_eq!(request.timeout(), Some(&HYDRATION_REQUEST_TIMEOUT));
                assert_eq!(request.url().origin().ascii_serialization(), GRAPH);
                assert_eq!(request.url().path(), "/v1.0/me/messages/msg%2F+==");
                requests.push(request.url().query_pairs().into_owned().collect::<Vec<_>>());
                Ok(responses.pop_front().expect("unexpected request"))
            }),
            Ok(Some(html.into()))
        );
        let select = vec![("$select".into(), "id,body,from".into())];
        assert_eq!(requests, [select.clone(), select, vec![]]);
        assert_eq!(
            db.query_row("SELECT html_body FROM messages WHERE id=7", [], |r| r
                .get::<_, String>(0))
                .unwrap(),
            html
        );
    }

    #[test]
    fn hydrate_bounds_retries_and_does_not_retry_authorization_missing_mail_or_throttling() {
        let status = |code| Ok(hydration_status(code));
        for (responses, expected) in [
            (
                vec![status(500), status(500), status(500)],
                Err(SyncError::ReaderGraphStatus(500)),
            ),
            (
                vec![
                    status(500),
                    Ok(hydrated_response("id", "html", "<b>Retry</b>")),
                ],
                Ok(Some("<b>Retry</b>".into())),
            ),
            (
                vec![Err(SyncError::ReaderGraph), status(502)],
                Err(SyncError::ReaderGraphStatus(502)),
            ),
            (vec![status(401)], Err(SyncError::ReaderGraphStatus(401))),
            (vec![status(403)], Err(SyncError::ReaderGraphStatus(403))),
            (vec![status(404)], Ok(None)),
            (vec![status(429)], Err(SyncError::ReaderGraphStatus(429))),
            (
                vec![Ok(HydrationResponse::Status {
                    code: 503,
                    has_retry_after: true,
                })],
                Err(SyncError::ReaderGraphStatus(503)),
            ),
        ] {
            let mut responses = VecDeque::from(responses);
            assert_eq!(
                fetch_message_body("id", |_| responses.pop_front().expect("unexpected request"))
                    .map(|message| message
                        .and_then(|message| message.body.html().map(str::to_owned))),
                expected
            );
            assert!(responses.is_empty());
        }
        assert!(
            SyncError::ReaderGraphStatus(500)
                .to_string()
                .contains("formatted Outlook message (HTTP 500)")
        );
        assert!(
            SyncError::GraphStatus(500)
                .to_string()
                .contains("Outlook folder request (HTTP 500)")
        );
    }

    #[test]
    fn hydrate_rejects_fallback_body_without_matching_identity() {
        let mut db = Connection::open_in_memory().unwrap();
        hydrate_fixture(&db);
        let mut calls = 0;
        assert_eq!(
            hydrate_message(&mut db, 7, fixture_authorization, |_, url| {
                calls += 1;
                if url.query().is_some() {
                    Ok(hydration_status(400))
                } else {
                    Ok(hydrated_response(
                        "not-msg/+==",
                        "html",
                        "<b>Wrong message</b>",
                    ))
                }
            }),
            Err(SyncError::ReaderInvalidMessage)
        );
        assert_eq!(calls, 2);
        assert!(
            db.query_row(
                "SELECT html_body IS NULL FROM messages WHERE id=7",
                [],
                |r| r.get::<_, bool>(0)
            )
            .unwrap()
        );
    }

    #[test]
    fn hydrate_fetches_only_one_immutable_message_and_updates_only_html() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("fixture.db");
        let mut db = Connection::open(&path).unwrap();
        hydrate_fixture(&db);
        let reader = inkwell_tauri::Workspace::open(&path).unwrap();
        assert_eq!(reader.message(7).unwrap().html_body, None);
        let html = "<p>Fetched <em>HTML</em></p><img src='https://example.test/remote.png'>";
        let fetched = hydrate_message(&mut db, 7, fixture_authorization, |_, url| {
            assert_eq!(url.origin().ascii_serialization(), GRAPH);
            assert_eq!(url.path(), "/v1.0/me/messages/msg%2F+==");
            assert_eq!(
                url.query_pairs().into_owned().collect::<Vec<_>>(),
                [("$select".into(), "id,body,from".into())]
            );
            Ok(hydrated_response("msg/+==", "HTML", html))
        });
        assert_eq!(fetched, Ok(Some(html.into())));
        let message = reader.message(7).unwrap();
        assert_eq!(message.body, "Useful plain text");
        assert_eq!(message.html_body.as_deref(), Some(html));
        assert!(!message.allow_remote_images);
        assert_eq!(hydrate_outlook_html(&path, 7), fetched);
        inkwell_tauri::Workspace::set_remote_images(&path, 7, html, true).unwrap();
        assert!(reader.message(7).unwrap().allow_remote_images);
        assert!(!reader.message(8).unwrap().allow_remote_images);
        assert!(db.query_row("SELECT html_body=? AND body='Useful plain text' AND folder='trash' AND unread=0 AND starred=1 AND tags='[1]' FROM messages WHERE id=7", [html], |r| r.get::<_, bool>(0)).unwrap());
        assert!(db.query_row("SELECT (SELECT html_body IS NULL FROM messages WHERE id=8) AND (SELECT state='pending' AND kind='move' FROM provider_jobs WHERE id=1)", [], |r| r.get::<_, bool>(0)).unwrap());
        assert_eq!(
            hydrate_message::<()>(
                &mut db,
                7,
                |_, _| panic!("already cached"),
                |_, _| unreachable!()
            ),
            fetched
        );
    }

    #[test]
    fn hydrate_rejects_wrong_id_and_does_not_treat_text_as_html() {
        let mut db = Connection::open_in_memory().unwrap();
        hydrate_fixture(&db);
        for (id, content_type, content, result) in [
            (
                "other",
                "html",
                "<b>Wrong</b>",
                Err(SyncError::ReaderInvalidMessage),
            ),
            ("msg/+==", "text", "<b>Literal text</b>", Ok(None)),
            ("msg/+==", "html", "  ", Ok(None)),
        ] {
            assert_eq!(
                hydrate_message(&mut db, 7, fixture_authorization, |_, _| Ok(
                    hydrated_response(id, content_type, content)
                )),
                result
            );
        }
        assert!(
            db.query_row(
                "SELECT html_body IS NULL FROM messages WHERE id=7",
                [],
                |r| r.get::<_, bool>(0)
            )
            .unwrap()
        );
        assert_eq!(
            hydrate_message::<()>(
                &mut db,
                7,
                |_, _| Err(SyncError::Permission),
                |_, _| panic!("no authorization")
            ),
            Err(SyncError::Permission)
        );
        for change in [
            "UPDATE accounts SET provider='imap' WHERE id=1",
            "UPDATE messages SET remote_key='2:graph:wrong' WHERE id=7",
            "UPDATE messages SET folder='drafts' WHERE id=7",
        ] {
            let mut db = Connection::open_in_memory().unwrap();
            hydrate_fixture(&db);
            db.execute_batch(change).unwrap();
            assert_eq!(
                hydrate_message::<()>(
                    &mut db,
                    7,
                    |_, _| panic!("ineligible"),
                    |_, _| unreachable!()
                ),
                Ok(None)
            );
        }
    }

    #[test]
    fn hydrate_caches_sender_name_only_for_an_unchanged_matching_bare_address() {
        for (initial_sender, graph_address, concurrent_change, body_type, expected_sender) in [
            (
                "Alice@EXAMPLE.test",
                "alice@example.test",
                None,
                "html",
                "Alice Example <Alice@EXAMPLE.test>",
            ),
            (
                "Alice@EXAMPLE.test",
                "alice@example.test",
                None,
                "text",
                "Alice Example <Alice@EXAMPLE.test>",
            ),
            (
                "Alice@EXAMPLE.test",
                "someone@example.test",
                None,
                "html",
                "Alice@EXAMPLE.test",
            ),
            (
                "Alice@EXAMPLE.test",
                "alice@example.test",
                Some("ALICE@EXAMPLE.test"),
                "html",
                "ALICE@EXAMPLE.test",
            ),
            (
                "Saved Name <Alice@EXAMPLE.test>",
                "alice@example.test",
                None,
                "html",
                "Saved Name <Alice@EXAMPLE.test>",
            ),
        ] {
            let dir = tempfile::tempdir().unwrap();
            let path = dir.path().join("fixture.db");
            let fixture = Connection::open(&path).unwrap();
            hydrate_fixture(&fixture);
            fixture
                .execute("UPDATE messages SET sender=? WHERE id=7", [initial_sender])
                .unwrap();
            let mut db = writer(&path).unwrap();
            let html = "<p>Body</p>";
            assert_eq!(
                hydrate_message(&mut db, 7, fixture_authorization, |_, _| {
                    if let Some(sender) = concurrent_change {
                        fixture
                            .execute("UPDATE messages SET sender=? WHERE id=7", [sender])
                            .unwrap();
                    }
                    Ok(HydrationResponse::Body(serde_json::to_vec(&json!({
                    "id": "msg/+==", "body": {"contentType": body_type, "content": html},
                    "from": {"emailAddress": {"name": "Alice Example", "address": graph_address}}
                })).unwrap()))
                }),
                Ok((body_type == "html").then(|| html.to_owned()))
            );
            let cached: (String, String, String) = fixture
                .query_row(
                    "SELECT sender,sender_key,domain_key FROM messages WHERE id=7",
                    [],
                    |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)),
                )
                .unwrap();
            assert_eq!(
                cached,
                (
                    expected_sender.into(),
                    "alice@example.test".into(),
                    "example.test".into()
                )
            );
        }
    }

    #[test]
    fn hydrate_requires_a_graph_mail_read_grant() {
        let dir = tempfile::tempdir().unwrap();
        let vault = fixture_vault(dir.path());
        for (scope, expected) in [
            ("Mail.Read https://graph.microsoft.com/User.Read", Ok(())),
            ("https://graph.microsoft.com/Mail.ReadWrite", Ok(())),
            (
                "Mail.ReadBasic Mail.Send https://other.example/Mail.Read",
                Err(SyncError::Permission),
            ),
        ] {
            let grant = vault.seal(&json!({"scope": scope}).to_string());
            assert_eq!(require_mail_read(&vault, &grant), expected);
        }
    }

    #[test]
    fn hydrate_revalidates_identity_and_preserves_concurrent_html() {
        for (change, expected) in [
            (
                "UPDATE messages SET remote_key='1:graph:replacement' WHERE id=7",
                Err(SyncError::WorkspaceChanged),
            ),
            (
                "UPDATE accounts SET secret='reconnected' WHERE id=1",
                Err(SyncError::WorkspaceChanged),
            ),
            (
                "DELETE FROM messages WHERE id=7",
                Err(SyncError::WorkspaceChanged),
            ),
            (
                "UPDATE messages SET html_body='Concurrent HTML' WHERE id=7",
                Ok(Some("Concurrent HTML".into())),
            ),
        ] {
            let dir = tempfile::tempdir().unwrap();
            let path = dir.path().join("fixture.db");
            let mut db = Connection::open(&path).unwrap();
            hydrate_fixture(&db);
            let concurrent = Connection::open(path).unwrap();
            assert_eq!(
                hydrate_message(&mut db, 7, fixture_authorization, |_, _| {
                    concurrent.execute_batch(change).unwrap();
                    Ok(hydrated_response("msg/+==", "html", "<p>Stale fetch</p>"))
                }),
                expected
            );
            assert!(
                db.query_row(
                    "SELECT count(*)=0 FROM messages WHERE html_body='<p>Stale fetch</p>'",
                    [],
                    |r| r.get::<_, bool>(0)
                )
                .unwrap()
            );
        }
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
    fn caches_sender_names_without_changing_canonical_keys() {
        let mut db = Connection::open_in_memory().unwrap();
        schema(&db);
        let cases = [
            ("plain", json!(null), "Alice@EXAMPLE.test"),
            (
                "named",
                json!("Alice Example"),
                "Alice Example <Alice@EXAMPLE.test>",
            ),
            (
                "punctuated",
                json!("Example, Alice"),
                "\"Example, Alice\" <Alice@EXAMPLE.test>",
            ),
            ("invalid", json!("Untrusted <sender>"), "Alice@EXAMPLE.test"),
            ("controls", json!("Bad\r\nName"), "Alice@EXAMPLE.test"),
            (
                "repeated",
                json!("alice@example.test"),
                "Alice@EXAMPLE.test",
            ),
        ];
        let messages = cases
            .iter()
            .map(|(id, name, _)| {
                let mut value = message(id);
                value["from"]["emailAddress"]["name"] = name.clone();
                value
            })
            .collect::<Vec<_>>();
        let expected = snapshot(&db, 1).unwrap();
        let batch = fixture(vec![json!({"value": messages})]).unwrap();
        assert_eq!(
            apply(&mut db, &expected, batch).unwrap().inserted,
            cases.len()
        );
        for (id, _, sender) in cases {
            let row: (String, String, String) = db
                .query_row(
                    "SELECT sender,sender_key,domain_key FROM messages WHERE remote_key=?",
                    [format!("1:graph:{id}")],
                    |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)),
                )
                .unwrap();
            assert_eq!(
                row,
                (
                    sender.into(),
                    "alice@example.test".into(),
                    "example.test".into()
                )
            );
        }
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
                updated: 0,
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
        assert_eq!(expected.account.account_id, 1);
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
                    updated: 0,
                    pages: 1,
                    more_available: true
                },
                SyncReport {
                    inserted: 1,
                    updated: 0,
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
                super::snapshot(&db, Selection::CachedFolder(id)).err(),
                Some(SyncError::Account)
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
        assert!(continuation("https://graph.microsoft.com/v1.0/me/mailFolders/id%2f%2B%3D%3D/messages?$skiptoken=2", "id/+==", false, false).is_ok());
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

    fn fixture_delta(
        db: &mut Connection,
        selection: Selection,
        assert_url: impl FnOnce(Url),
        response: Result<Value, SyncError>,
    ) -> Result<SyncReport, SyncError> {
        delta_step(db, selection, |db, _, url| {
            assert_url(url);
            Ok((
                super::snapshot(db, selection)?,
                response.map(|body| body.to_string().into_bytes()),
            ))
        })
    }

    #[test]
    fn incremental_delta_only_enriches_matching_bare_cached_senders() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("fixture.db");
        let mut db = Connection::open(&path).unwrap();
        schema(&db);
        prepare_delta(&db).unwrap();
        let folder = Selection::Inbox(1);
        let delta =
            format!("{GRAPH}/v1.0/me/mailFolders/cached-inbox/messages/delta?$deltatoken=next");
        let cases = [
            (
                "match",
                "Alice@EXAMPLE.test",
                "alice@example.test",
                "Alice, Example",
                true,
            ),
            (
                "mismatch",
                "Alice@EXAMPLE.test",
                "other@example.test",
                "Other",
                false,
            ),
            (
                "named",
                "Saved Name <Alice@EXAMPLE.test>",
                "alice@example.test",
                "Alice",
                false,
            ),
            (
                "invalid",
                "Alice@EXAMPLE.test",
                "alice@example.test",
                "Bad <Name>",
                false,
            ),
            (
                "address-only",
                "Alice@EXAMPLE.test",
                "alice@example.test",
                "alice@example.test",
                false,
            ),
            (
                "blocked",
                "Alice@EXAMPLE.test",
                "alice@example.test",
                "Alice",
                false,
            ),
        ];
        let mut changes = Vec::new();
        for (id, (key, cached, address, name, _)) in (1_i64..).zip(&cases) {
            db.execute(
                "INSERT INTO messages(id,account_id,remote_key,folder,remote_folder_id,sender,recipient,cc,bcc,subject,body,html_body,date,unread,starred,flagged,tags,local_folder_override)
                 VALUES(?,1,?,'trash',9,?,'recipient','cc','bcc','Local subject','Local body','Local HTML','local date',0,1,0,'[1]',1)",
                params![id, format!("1:graph:{key}"), cached],
            ).unwrap();
            let mut graph = message(key);
            graph["from"] = json!({"emailAddress": {"address": address, "name": name}});
            changes.push(graph);
        }
        db.execute_batch(r#"
            INSERT INTO provider_jobs VALUES(1,1,'mail',6,'move','{"remote_id":"blocked"}','pending');
        "#).unwrap();
        fixture_delta(
            &mut db,
            folder,
            |_| {},
            Ok(json!({"value": [], "@odata.deltaLink": delta})),
        )
        .unwrap();
        let report = fixture_delta(
            &mut db,
            folder,
            |url| assert_eq!(url.as_str(), delta),
            Ok(json!({"value": changes, "@odata.deltaLink": delta})),
        )
        .unwrap();
        assert_eq!(report.inserted, 0);
        drop(db);
        let reader = inkwell_tauri::Workspace::open(&path).unwrap();
        let db = writer(&path).unwrap();
        for (id, (key, original, _, _, enriched)) in (1_i64..).zip(cases) {
            let expected = if enriched {
                "\"Alice, Example\" <Alice@EXAMPLE.test>"
            } else {
                original
            };
            assert_eq!(reader.message(id).unwrap().sender, expected);
            assert!(db.query_row(
                "SELECT sender=? AND sender_key='alice@example.test' AND domain_key='example.test' AND subject_key='local subject'
                 AND folder='trash' AND remote_folder_id=9 AND local_folder_override=1 AND recipient='recipient' AND cc='cc' AND bcc='bcc'
                 AND subject='Local subject' AND body='Local body' AND html_body='Local HTML' AND date='local date'
                 AND unread=0 AND starred=1 AND flagged=0 AND tags='[1]' FROM messages WHERE remote_key=?",
                params![expected, format!("1:graph:{key}")], |r| r.get::<_, bool>(0),
            ).unwrap(), "unexpected update for {key}");
        }
        assert!(db.query_row("SELECT (SELECT count(*) FROM messages)=6 AND NOT EXISTS (SELECT 1 FROM message_attachment_status) AND EXISTS (SELECT 1 FROM provider_jobs WHERE id=1 AND state='pending')", [], |r| r.get::<_, bool>(0)).unwrap());
    }

    #[test]
    fn native_delta_resumes_after_reopen_and_polls_only_changes() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("fixture.db");
        let mut db = Connection::open(&path).unwrap();
        schema(&db);
        prepare_delta(&db).unwrap();
        let folder = Selection::CachedFolder(9);
        let next = format!(
            "{GRAPH}/v1.0/me/mailfolders('Ham%2F%2B%3D%3D')/messages/delta?$skiptoken=next"
        );
        let delta =
            format!("{GRAPH}/v1.0/me/mailFolders/Ham%2F+==/messages/delta?$deltatoken=checkpoint");
        let report = fixture_delta(
            &mut db,
            folder,
            |url| assert!(url.path().ends_with("/Ham%2F+==/messages/delta")),
            Ok(json!({"value": [message("first")], "@odata.nextLink": next})),
        )
        .unwrap();
        assert_eq!(
            report,
            SyncReport {
                pages: 1,
                inserted: 1,
                updated: 0,
                more_available: true
            }
        );
        drop(db);
        let mut db = writer(&path).unwrap();
        let report = fixture_delta(
            &mut db,
            folder,
            |url| assert_eq!(url.as_str(), next),
            Ok(json!({"value": [], "@odata.deltaLink": delta})),
        )
        .unwrap();
        assert_eq!(
            report,
            SyncReport {
                pages: 1,
                inserted: 0,
                updated: 0,
                more_available: false
            }
        );
        let report = fixture_delta(&mut db, folder, |url| assert_eq!(url.as_str(), delta),
            Ok(json!({"value": [message("second"), {"id":"first", "@removed":{"reason":"deleted"}}], "@odata.deltaLink": delta}))).unwrap();
        assert_eq!(report.inserted, 1);
        assert!(
            db.query_row(
                "SELECT count(*)=2 FROM messages WHERE remote_folder_id=9",
                [],
                |r| r.get::<_, bool>(0)
            )
            .unwrap()
        );
        assert!(
            db.query_row(
                "SELECT delta_url='ham-delta' FROM mail_sync_state WHERE folder_id=9",
                [],
                |r| r.get::<_, bool>(0)
            )
            .unwrap()
        );
        let reset = fixture_delta(
            &mut db,
            folder,
            |url| assert_eq!(url.as_str(), delta),
            Err(SyncError::GraphStatus(410)),
        )
        .unwrap();
        assert!(reset.more_available && reset.pages == 0);
        assert!(
            db.query_row("SELECT count(*)=0 FROM native_outlook_delta", [], |r| r
                .get::<_, bool>(0))
                .unwrap()
        );
        assert!(
            db.query_row("SELECT count(*)=2 FROM messages", [], |r| r
                .get::<_, bool>(0))
                .unwrap()
        );
    }

    #[test]
    fn native_delta_rejects_bad_links_and_rolls_back_its_checkpoint_with_the_page() {
        let mut db = Connection::open_in_memory().unwrap();
        schema(&db);
        prepare_delta(&db).unwrap();
        let folder = Selection::CachedFolder(9);
        let next = format!("{GRAPH}/v1.0/me/mailFolders/Ham%2F+==/messages/delta?$skiptoken=next");
        for (link, error) in [
            (
                format!("{GRAPH}/v1.0/me/mailfolders('other-inbox')/messages/delta?$skiptoken=a"),
                SyncError::UnsafeLink,
            ),
            (
                "https://other.test/v1.0/me/mailFolders/Ham%2F+==/messages/delta?$skiptoken=a"
                    .into(),
                SyncError::UnsafeLink,
            ),
        ] {
            assert_eq!(
                fixture_delta(
                    &mut db,
                    folder,
                    |_| {},
                    Ok(json!({"value": [message("bad")], "@odata.nextLink": link}))
                ),
                Err(error)
            );
        }
        db.execute_batch("CREATE TRIGGER reject_message BEFORE INSERT ON messages BEGIN SELECT RAISE(ABORT,'fixture'); END").unwrap();
        assert_eq!(
            fixture_delta(
                &mut db,
                folder,
                |_| {},
                Ok(json!({"value": [message("bad")], "@odata.nextLink": next}))
            ),
            Err(SyncError::Workspace)
        );
        assert!(db.query_row("SELECT (SELECT count(*) FROM native_outlook_delta)=0 AND (SELECT count(*) FROM messages)=0", [], |r| r.get::<_, bool>(0)).unwrap());
        fixture_delta(
            &mut db,
            folder,
            |_| {},
            Ok(json!({"value": [], "@odata.nextLink": next})),
        )
        .unwrap();
        assert_eq!(
            fixture_delta(
                &mut db,
                folder,
                |_| {},
                Ok(json!({"value": [], "@odata.nextLink": next}))
            ),
            Err(SyncError::RepeatedPage)
        );
    }

    #[test]
    fn scheduler_discovers_all_cached_microsoft_targets_and_bounds_each_pass() {
        let db = Connection::open_in_memory().unwrap();
        schema(&db);
        db.execute_batch("INSERT INTO accounts VALUES (3,'c@example.test','fixture','jmap','client'),(4,'d@example.test','fixture','microsoft','client');
            INSERT INTO remote_folders VALUES(10,3,'jmap',''),(11,4,'custom','');
            WITH RECURSIVE c(i) AS (SELECT 20 UNION ALL SELECT i+1 FROM c WHERE i<40)
            INSERT INTO remote_folders SELECT i,1,'folder-' || i,'' FROM c;").unwrap();
        let targets = targets(&db).unwrap();
        assert_eq!(targets.len(), 26);
        assert!(targets.iter().all(|target| target.account != 3));
        assert!(targets.contains(&Target {
            account: 4,
            selection: Selection::Inbox(4)
        }));
        let mut service = SyncService::default();
        let now = Instant::now();
        let first = service.plan(&targets, None, now).unwrap();
        assert_eq!(first.len(), MAX_FOLDERS_PER_PASS);
        service.run_plan(&first, || now, |_| Ok(SyncReport::default()), |_| {});
        let second = service
            .plan(&targets, None, now + BACKFILL_INTERVAL)
            .unwrap();
        assert!(second.iter().all(|target| !first.contains(target)));
        service.run_plan(&second, || now, |_| Ok(SyncReport::default()), |_| {});
        let third = service
            .plan(&targets, None, now + BACKFILL_INTERVAL)
            .unwrap();
        assert_eq!(third.len(), 2);
        assert!(
            third
                .iter()
                .all(|target| !first.contains(target) && !second.contains(target))
        );
        service.run_plan(
            &third,
            || now,
            |target| {
                if target.selection == Selection::Inbox(4) {
                    Err(SyncError::Throttled(Duration::from_secs(180)))
                } else {
                    panic!("should honor cooldown even for another folder in the same account");
                }
            },
            |_| {},
        );
        assert_eq!(
            service.plan(&targets, Some(Some(11)), now),
            Err(SyncError::Throttled(Duration::from_secs(180)))
        );
        assert_eq!(service.summary(&targets, now).retry_after, POLL_INTERVAL);
    }

    #[test]
    fn outlook_write_access_checks_grant_without_an_inbox() {
        let dir = tempfile::tempdir().unwrap();
        let vault = fixture_vault(dir.path());
        let path = dir.path().join("fixture.db");
        let db = Connection::open(&path).unwrap();
        schema(&db);
        db.execute("DELETE FROM remote_folders WHERE account_id=1", [])
            .unwrap();
        let grant = vault.seal(r#"{"access_token":"fixture-token","expires_at":4102444800,"scope":"https://graph.microsoft.com/Mail.ReadWrite Calendars.ReadWrite https://example.test/Mail.Send"}"#);
        db.execute("UPDATE accounts SET secret=? WHERE id=1", [grant])
            .unwrap();
        assert!(outlook_access(&path, 1, "Mail.ReadWrite").is_ok());
        assert!(outlook_access(&path, 1, "Calendars.ReadWrite").is_ok());
        assert!(
            matches!(outlook_access(&path, 1, "Mail.Send"), Err(error) if error == SyncError::Permission.to_string())
        );
        assert!(
            matches!(outlook_access(&path, 99, "Mail.ReadWrite"), Err(error) if error == SyncError::Account.to_string())
        );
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
        let account = load_account(&db, 1).unwrap();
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
        assert_eq!(load_account(&db, 1).unwrap().secret, stored);
        let clear: Value = serde_json::from_str(&vault.unseal(&stored).unwrap()).unwrap();
        assert_eq!(
            clear,
            json!({"access_token":"new","expires_at":3700.0,"refresh_token":"rotated","scope":"Mail.Read","extra":true})
        );
        let updated = load_account(&db, 1).unwrap();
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
        let account = load_account(&db, 1).unwrap();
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
        assert_eq!(load_account(&db, 1).unwrap().secret, "replacement");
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
