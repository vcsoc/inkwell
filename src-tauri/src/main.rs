#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

use inkwell_tauri::{
    Folder, MailFilters, Message, MessagePage, StoreError, Workspace,
    calendar::{CalendarSource, Event, EventFields},
    contacts::{Contact, ContactFields},
    drafts::{DraftFields, DraftVersion},
    workspace_database,
};

async fn read<T: Send + 'static>(
    operation: impl FnOnce(&Workspace) -> rusqlite::Result<T> + Send + 'static,
) -> Result<T, String> {
    tauri::async_runtime::spawn_blocking(move || {
        let path = workspace_database().ok_or(StoreError::Missing)?;
        Ok::<_, StoreError>(operation(&Workspace::open(&path)?)?)
    })
    .await
    .map_err(|_| "Could not start a workspace read.".to_owned())?
    .map_err(|error| error.to_string())
}

#[tauri::command]
async fn folders() -> Result<Vec<Folder>, String> {
    read(Workspace::folders).await
}
#[tauri::command]
async fn mark_folder_read(
    folder: String,
) -> Result<outlook_mail_write::folder_read::Report, String> {
    tauri::async_runtime::spawn_blocking(move || {
        let path = workspace_database().ok_or_else(|| StoreError::Missing.to_string())?;
        outlook_mail_write::folder_read::mark(&path, &folder)
    })
    .await
    .map_err(|_| "Could not start marking the folder as read.".to_owned())?
}
#[tauri::command]
async fn messages(
    folder: String,
    search: String,
    offset: u32,
    scope: Option<String>,
    filters: Option<MailFilters>,
) -> Result<MessagePage, String> {
    let scope = scope.unwrap_or_else(|| "folder".into());
    if !matches!(scope.as_str(), "folder" | "subfolders" | "all") {
        return Err("Unknown search scope.".into());
    }
    let filters = filters.unwrap_or_default();
    if !filters.valid() {
        return Err("Check the mail filter dates.".into());
    }
    read(move |workspace| workspace.filtered_messages(&folder, &search, offset, &scope, &filters))
        .await
}
#[tauri::command]
async fn workspace_results(query: String) -> Result<inkwell_tauri::WorkspaceResults, String> {
    read(move |workspace| workspace.workspace_results(&query)).await
}
#[tauri::command]
async fn message(id: i64) -> Result<Message, String> {
    read(move |workspace| workspace.message(id)).await
}
#[tauri::command]
async fn load_outlook_html(id: i64) -> Result<Option<String>, String> {
    if id <= 0 {
        return Err("Select an Outlook message first.".into());
    }
    tauri::async_runtime::spawn_blocking(move || {
        let path = workspace_database().ok_or_else(|| StoreError::Missing.to_string())?;
        mail_sync::hydrate_outlook_html(&path, id).map_err(|error| error.to_string())
    })
    .await
    .map_err(|_| "Could not start loading the formatted message.".to_owned())?
}
#[tauri::command]
async fn set_remote_images(id: i64, html: String, allow: bool) -> Result<(), String> {
    if html.len() > 2_000_000 {
        return Err("This email is too large for a formatted preview.".into());
    }
    tauri::async_runtime::spawn_blocking(move || {
        let path = workspace_database().ok_or(StoreError::Missing)?;
        Workspace::set_remote_images(&path, id, &html, allow)
    })
    .await
    .map_err(|_| "Could not update image permissions.".to_owned())?
    .map_err(|error| error.to_string())
}
#[tauri::command]
async fn contacts() -> Result<Vec<Contact>, String> {
    read(Workspace::contacts).await
}
async fn contact_write<T: Send + 'static>(
    operation: impl FnOnce(&mut Workspace) -> Result<T, StoreError> + Send + 'static,
) -> Result<T, String> {
    tauri::async_runtime::spawn_blocking(move || {
        let path = workspace_database().ok_or(StoreError::Missing)?;
        operation(&mut Workspace::open_for_contacts(&path)?)
    })
    .await
    .map_err(|_| "Could not start the contact update.".to_owned())?
    .map_err(|error| error.to_string())
}
#[tauri::command]
async fn save_contact(
    id: Option<i64>,
    prior: Option<ContactFields>,
    fields: ContactFields,
) -> Result<i64, String> {
    contact_write(move |workspace| workspace.save_contact(id, prior, fields)).await
}
#[tauri::command]
async fn delete_contact(id: i64, prior: ContactFields) -> Result<(), String> {
    contact_write(move |workspace| workspace.delete_contact(id, prior)).await
}
#[tauri::command]
async fn set_contact_avatar(id: i64, email: String, avatar: Option<String>) -> Result<(), String> {
    contact_write(move |workspace| workspace.set_contact_avatar(id, &email, avatar)).await
}
#[tauri::command]
async fn plain_draft(id: i64) -> Result<Option<(DraftVersion, DraftFields)>, String> {
    tauri::async_runtime::spawn_blocking(move || {
        let path = workspace_database().ok_or(StoreError::Missing)?;
        Workspace::open(&path)?.plain_draft(id)
    })
    .await
    .map_err(|_| "Could not open the draft.".to_owned())?
    .map_err(|error| error.to_string())
}
#[tauri::command]
async fn save_draft(
    key: String,
    expected: Option<DraftVersion>,
    fields: DraftFields,
) -> Result<DraftVersion, String> {
    tauri::async_runtime::spawn_blocking(move || {
        let path = workspace_database().ok_or(StoreError::Missing)?;
        Workspace::open_for_drafts(&path)?.save_draft(key, expected, fields)
    })
    .await
    .map_err(|_| "Could not save the draft.".to_owned())?
    .map_err(|error| error.to_string())
}
mod admin;
mod assistant;
mod assistant_browser;
mod assistant_categories;
mod geocode;
mod laya;

#[tauri::command]
async fn classification_settings(
    command: String,
    input: Option<assistant_categories::Config>,
) -> Result<assistant_categories::Config, String> {
    tauri::async_runtime::spawn_blocking(move || assistant_categories::configure(&command, input))
        .await
        .map_err(|_| "Could not open classification settings.".to_string())?
}

#[tauri::command]
async fn assistant_categories(
    command: String,
    webview: tauri::Webview,
    progress: Option<tauri::ipc::JavaScriptChannelId>,
) -> Result<assistant_categories::Snapshot, String> {
    let stream = progress.map(|id| id.channel_on(webview));
    tauri::async_runtime::spawn_blocking(move || {
        if command == "start" && !assistant::enabled()? {
            return Err("Enable Inkwell AI Assistant first.".into());
        }
        assistant_categories::control(&command, stream)
    })
    .await
    .map_err(|_| "Inbox analysis worker stopped.".to_string())?
}
mod assistant_model;
mod local_translation;
mod mail_rules;

#[tauri::command]
async fn assistant_control(
    command: String,
    ids: Option<Vec<i64>>,
    job: Option<u64>,
) -> Result<assistant::Snapshot, String> {
    tauri::async_runtime::spawn_blocking(move || {
        if command == "disable" || command == "start" {
            let _ = assistant_categories::control("stop", None);
        }
        assistant::control(&command, ids.unwrap_or_default(), job)
    })
    .await
    .map_err(|_| "Assistant worker stopped.".to_string())?
}
mod gmail;
mod mail_sync;

#[tauri::command]
async fn manage_mail_rules(
    command: String,
    rule: Option<mail_rules::Rule>,
) -> Result<Vec<mail_rules::Rule>, String> {
    tauri::async_runtime::spawn_blocking(move || {
        let path = workspace_database().ok_or_else(|| StoreError::Missing.to_string())?;
        mail_rules::manage(&path, &command, rule)
    })
    .await
    .map_err(|_| "Could not start email rule manager.".to_string())?
}

#[tauri::command]
async fn run_mail_rules(
    webview: tauri::Webview,
    progress: Option<tauri::ipc::JavaScriptChannelId>,
    folder: String,
    subfolders: bool,
    rule_id: Option<i64>,
) -> Result<mail_rules::RunReport, String> {
    tauri::async_runtime::spawn_blocking(move || {
        let path = workspace_database().ok_or_else(|| StoreError::Missing.to_string())?;
        let stream = progress.map(|id| id.channel_on(webview));
        mail_rules::run(&path, &folder, subfolders, rule_id, |done, total| {
            if let Some(channel) = &stream {
                let _ = channel.send((done, total));
            }
        })
    })
    .await
    .map_err(|_| "Email rule worker stopped. Check Outlook before retrying.".to_string())?
}
mod outlook_calendar_write;
mod outlook_mail_write;

#[derive(Clone, Default, serde::Serialize)]
struct InboxJob {
    running: bool,
    rules_applied: usize,
    pages: usize,
    inserted: usize,
    total_inserted: usize,
    total_updated: usize,
    accounts: usize,
    errors: Vec<String>,
    folder_id: Option<i64>,
    manual: bool,
    more_available: bool,
}
static INBOX_JOB: std::sync::Mutex<Option<InboxJob>> = std::sync::Mutex::new(None);
static SYNC_TRIGGER: std::sync::OnceLock<std::sync::mpsc::SyncSender<Option<i64>>> =
    std::sync::OnceLock::new();

#[tauri::command]
fn inbox_job_status() -> Option<InboxJob> {
    INBOX_JOB.lock().ok()?.clone()
}

#[tauri::command]
fn start_inbox_job(folder_id: Option<i64>) -> Result<InboxJob, String> {
    if folder_id.is_some_and(|id| id <= 0) {
        return Err("Choose a connected Outlook folder.".into());
    }
    let trigger = SYNC_TRIGGER.get().ok_or("Outlook sync is unavailable.")?;
    let mut slot = INBOX_JOB
        .lock()
        .map_err(|_| "Outlook sync is unavailable.")?;
    if let Some(job) = slot.as_ref().filter(|job| job.running) {
        return Ok(job.clone());
    }
    trigger
        .try_send(folder_id)
        .map_err(|_| "Outlook sync is unavailable.")?;
    let job = InboxJob {
        running: true,
        total_inserted: slot.as_ref().map_or(0, |job| job.total_inserted),
        total_updated: slot.as_ref().map_or(0, |job| job.total_updated),
        folder_id,
        manual: true,
        ..InboxJob::default()
    };
    *slot = Some(job.clone());
    Ok(job)
}

fn launch_outlook_sync() -> std::io::Result<()> {
    let (trigger, requests) = std::sync::mpsc::sync_channel(1);
    std::thread::Builder::new()
        .name("outlook-sync".into())
        .spawn(move || {
            use std::sync::mpsc::RecvTimeoutError;
            let mut service = mail_sync::SyncService::default();
            let mut wait = std::time::Duration::ZERO;
            loop {
                // Check the channel while holding the same lock used when enqueuing manual
                // work so an automatic pass never overwrites an already queued request.
                let request = match requests.recv_timeout(wait) {
                    Ok(folder) => Some(folder),
                    Err(RecvTimeoutError::Timeout) => None,
                    Err(RecvTimeoutError::Disconnected) => break,
                };
                let Ok(mut slot) = INBOX_JOB.lock() else {
                    break;
                };
                let request = request.or_else(|| requests.try_recv().ok());
                let total_updated = slot.as_ref().map_or(0, |job| job.total_updated);
                let total_inserted = slot.as_ref().map_or(0, |job| job.total_inserted);
                *slot = Some(InboxJob {
                    running: true,
                    total_inserted,
                    total_updated,
                    folder_id: request.flatten(),
                    manual: request.is_some(),
                    ..InboxJob::default()
                });
                drop(slot);

                let path = workspace_database();
                let result = match path.as_deref() {
                    Some(path) if path.exists() => service
                        .run(path, request, |result| {
                            if let Ok(mut slot) = INBOX_JOB.lock() {
                                if let Some(job) = slot.as_mut() {
                                    match result {
                                        Ok(page) => {
                                            job.pages += page.pages;
                                            job.inserted += page.inserted;
                                            job.total_inserted += page.inserted;
                                            job.total_updated += page.updated;
                                        }
                                        Err(error) => {
                                            let error = error.to_string();
                                            if !job.errors.contains(&error) {
                                                job.errors.push(error);
                                            }
                                        }
                                    }
                                }
                            }
                        })
                        .map(Some)
                        .map_err(|error| error.to_string()),
                    _ if request.is_some() => Err(StoreError::Missing.to_string()),
                    _ => Ok(None),
                };
                let delivery = match path.as_deref().filter(|p| p.is_file()) {
                    Some(path) => mail_rules::deliver(path),
                    None => Ok(0),
                };
                let Ok(mut slot) = INBOX_JOB.lock() else {
                    break;
                };
                let Some(job) = slot.as_mut() else {
                    break;
                };
                match delivery {
                    Ok(count) => job.rules_applied = count,
                    Err(reason) => job.errors.push(reason),
                }
                wait = match result {
                    Ok(Some(pass)) => {
                        job.accounts = pass.accounts;
                        job.more_available = pass.more_available;
                        pass.retry_after
                    }
                    Ok(None) => mail_sync::SyncService::IDLE,
                    Err(error) => {
                        job.errors.push(error);
                        mail_sync::SyncService::IDLE
                    }
                };
                job.running = false;
                admin::record_pass(job);
            }
        })?;
    SYNC_TRIGGER
        .set(trigger)
        .map_err(|_| std::io::Error::other("Outlook sync is already initialized"))
}

#[tauri::command]
async fn translate_draft(text: String, language: String) -> Result<String, String> {
    tauri::async_runtime::spawn_blocking(move || local_translation::translate(&text, &language))
        .await
        .map_err(|_| "Could not start local translation.".to_owned())?
        .map_err(str::to_owned)
}
#[tauri::command]
async fn open_external_link(url: String) -> Result<(), String> {
    let url = reqwest::Url::parse(&url).map_err(|_| "Invalid link.")?;
    if !matches!(url.scheme(), "http" | "https")
        || url.host_str().is_none()
        || !url.username().is_empty()
        || url.password().is_some()
        || url.as_str().len() > 8192
    {
        return Err("Only ordinary web links can be opened.".into());
    }
    tauri::async_runtime::spawn_blocking(move || {
        open::that_detached(url.as_str()).map_err(|_| "Could not open the browser.".to_owned())
    })
    .await
    .map_err(|_| "Could not start the browser.".to_owned())?
}
#[tauri::command]
async fn draft_clipboard(text: Option<String>) -> Result<String, String> {
    static CLIPBOARD: std::sync::Mutex<Option<arboard::Clipboard>> = std::sync::Mutex::new(None);
    if text.as_ref().is_some_and(|value| value.len() > 2_000_000) {
        return Err("Clipboard selection is too large.".into());
    }
    tauri::async_runtime::spawn_blocking(move || {
        let mut active = CLIPBOARD.lock().map_err(|_| "Clipboard is unavailable.")?;
        if active.is_none() {
            *active = Some(arboard::Clipboard::new().map_err(|_| "Clipboard is unavailable.")?);
        }
        let Some(clipboard) = active.as_mut() else {
            return Err("Clipboard is unavailable.");
        };
        if let Some(text) = text {
            clipboard
                .set_text(text)
                .map_err(|_| "Could not copy text.")?;
            Ok(String::new())
        } else {
            clipboard
                .get_text()
                .map_err(|_| "No text is available to paste.")
        }
    })
    .await
    .map_err(|_| "Clipboard is unavailable.".to_owned())?
    .map_err(str::to_owned)
}
#[tauri::command]
async fn recent_sent_addresses() -> Result<Vec<[String; 3]>, String> {
    read(Workspace::recent_sent_addresses).await
}
#[tauri::command]
async fn delete_plain_draft(expected: DraftVersion) -> Result<(), String> {
    tauri::async_runtime::spawn_blocking(move || {
        let path = workspace_database().ok_or(StoreError::Missing)?;
        Workspace::open_for_drafts(&path)?.delete_plain_draft(expected)
    })
    .await
    .map_err(|_| "Could not delete the draft.".to_owned())?
    .map_err(|e| e.to_string())
}
#[derive(serde::Serialize)]
struct CalendarEntry {
    #[serde(flatten)]
    event: Event,
    outlook_identity: Option<outlook_calendar_write::Identity>,
}
#[derive(serde::Serialize)]
struct CalendarRead {
    calendars: Vec<CalendarSource>,
    events: Vec<CalendarEntry>,
}
#[derive(serde::Deserialize)]
struct CalendarInput {
    #[serde(flatten)]
    fields: EventFields,
    #[serde(default)]
    color: String,
    outlook_identity: Option<outlook_calendar_write::Identity>,
}
fn calendar_provider_db(
    path: &std::path::Path,
    write: bool,
) -> Result<rusqlite::Connection, String> {
    use rusqlite::OpenFlags;
    let flags = if write {
        OpenFlags::SQLITE_OPEN_READ_WRITE
    } else {
        OpenFlags::SQLITE_OPEN_READ_ONLY
    };
    let db = rusqlite::Connection::open_with_flags(path, flags | OpenFlags::SQLITE_OPEN_NOFOLLOW)
        .map_err(|_| "Could not open the Outlook calendar cache.")?;
    db.busy_timeout(std::time::Duration::from_secs(4))
        .map_err(|_| "The calendar cache is unavailable.")?;
    db.pragma_update(None, "foreign_keys", true)
        .map_err(|_| "The calendar cache is unavailable.")?;
    Ok(db)
}
#[tauri::command]
async fn events(start: Option<String>, end: Option<String>) -> Result<CalendarRead, String> {
    tauri::async_runtime::spawn_blocking(move || {
        let path = workspace_database().ok_or_else(|| StoreError::Missing.to_string())?;
        let workspace = Workspace::open(&path).map_err(|e| e.to_string())?;
        let provider = calendar_provider_db(&path, false)?;
        let mut identities = std::collections::HashMap::new();
        let calendars = workspace
            .calendar_sources()
            .map_err(|e| StoreError::from(e).to_string())?;
        let events = workspace
            .display_events(start.as_deref(), end.as_deref())
            .map_err(|e| StoreError::from(e).to_string())?
            .into_iter()
            .map(|mut event| {
                let identity = if !event.editable && event.id > 0 && event.series_start.is_none() {
                    identities
                        .entry(event.id)
                        .or_insert_with(|| {
                            outlook_calendar_write::identity(&provider, event.id)
                                .ok()
                                .flatten()
                        })
                        .clone()
                } else {
                    None
                };
                event.editable |= identity.is_some();
                CalendarEntry {
                    event,
                    outlook_identity: identity,
                }
            })
            .collect();
        Ok(CalendarRead { calendars, events })
    })
    .await
    .map_err(|_| "Could not read the calendar.".to_owned())?
}
async fn calendar_write<T: Send + 'static>(
    operation: impl FnOnce(&mut Workspace) -> Result<T, StoreError> + Send + 'static,
) -> Result<T, String> {
    tauri::async_runtime::spawn_blocking(move || {
        let path = workspace_database().ok_or(StoreError::Missing)?;
        operation(&mut Workspace::open_for_calendar(&path)?)
    })
    .await
    .map_err(|_| "Could not start the calendar update.".to_owned())?
    .map_err(|e| e.to_string())
}
#[tauri::command]
async fn save_local_event(
    id: Option<i64>,
    prior: Option<CalendarInput>,
    fields: CalendarInput,
    personal: Option<bool>,
) -> Result<i64, String> {
    if !fields.color.is_empty()
        && !(fields.color.len() == 7
            && fields.color.starts_with('#')
            && fields.color[1..].bytes().all(|b| b.is_ascii_hexdigit()))
    {
        return Err("Choose a valid calendar color.".into());
    }
    if let Some(before) = prior
        .as_ref()
        .filter(|before| before.outlook_identity.is_some())
    {
        let before_id = before.outlook_identity.as_ref().unwrap().row_id;
        if id != Some(before_id) {
            return Err("The Outlook event changed.".into());
        }
        let prior = prior.unwrap();
        return tauri::async_runtime::spawn_blocking(move || {
            let path = workspace_database().ok_or_else(|| StoreError::Missing.to_string())?;
            let mut db = calendar_provider_db(&path, true)?;
            outlook_calendar_write::write(
                &mut db,
                &prior.outlook_identity.unwrap(),
                &prior.fields,
                Some(&fields.fields),
                |account| mail_sync::outlook_access(&path, account, "Calendars.ReadWrite"),
            )?;
            if prior.color != fields.color {
                Workspace::open_for_calendar(&path)
                    .and_then(|mut ws| ws.set_event_color(before_id, &fields.color))
                    .map_err(|_| {
                        "The Outlook edit was confirmed, but the display color could not be saved."
                            .to_owned()
                    })?;
            }
            Ok(before_id)
        })
        .await
        .map_err(|_| "Could not start the Outlook event update.".to_owned())?;
    }
    calendar_write(move |db| {
        let prior = prior.map(|value| value.fields);
        let id = if personal == Some(true) && id.is_none() && prior.is_none() {
            db.create_personal_event(fields.fields)?
        } else {
            db.save_local_event(id, prior, fields.fields)?
        };
        db.set_event_color(id, &fields.color)?;
        Ok(id)
    })
    .await
}
#[tauri::command]
async fn delete_local_event(id: i64, prior: CalendarInput) -> Result<(), String> {
    if let Some(identity) = prior.outlook_identity {
        if id != identity.row_id {
            return Err("The Outlook event changed.".into());
        }
        return tauri::async_runtime::spawn_blocking(move || {
            let path = workspace_database().ok_or_else(|| StoreError::Missing.to_string())?;
            let mut db = calendar_provider_db(&path, true)?;
            outlook_calendar_write::write(&mut db, &identity, &prior.fields, None, |account| {
                mail_sync::outlook_access(&path, account, "Calendars.ReadWrite")
            })
        })
        .await
        .map_err(|_| "Could not start the Outlook event deletion.".to_owned())?;
    }
    calendar_write(move |db| db.delete_local_event(id, prior.fields)).await
}

#[tauri::command]
async fn cached_folder_placements(id: i64) -> Result<Vec<(String, String, i64)>, String> {
    read(move |workspace| workspace.cached_folder_placements(id)).await
}

#[tauri::command]
async fn apply_outlook_mail(
    action: outlook_mail_write::OutlookMailAction,
    webview: tauri::Webview,
    progress: Option<tauri::ipc::JavaScriptChannelId>,
) -> Result<outlook_mail_write::OutlookMailReport, String> {
    let progress = progress.map(|id| id.channel_on::<_, (usize, usize)>(webview));
    tauri::async_runtime::spawn_blocking(move || {
        let path = workspace_database().ok_or_else(|| StoreError::Missing.to_string())?;
        outlook_mail_write::apply_with_progress(&path, &action, |processed, confirmed| {
            if let Some(channel) = &progress {
                let _ = channel.send((processed, confirmed));
            }
        })
    })
    .await
    .map_err(|_| "Could not start the Outlook mail operation.".to_owned())?
}

#[tauri::command]
async fn apply_local_mail(
    action: inkwell_tauri::mail_local_actions::LocalMailAction,
    webview: tauri::Webview,
    progress: Option<tauri::ipc::JavaScriptChannelId>,
) -> Result<inkwell_tauri::mail_local_actions::LocalMailResult, String> {
    let progress = progress.map(|id| id.channel_on::<_, (usize, usize)>(webview));
    tauri::async_runtime::spawn_blocking(move || {
        let path = workspace_database().ok_or(StoreError::Missing)?;
        Workspace::open_for_local_mail(&path)?.apply_local_mail_progress(&action, |processed| {
            if let Some(channel) = &progress {
                let _ = channel.send((processed, 0));
            }
        })
    })
    .await
    .map_err(|_| "Could not start the local mail operation.".to_owned())?
    .map_err(|error| error.to_string())
}

#[tauri::command]
async fn save_message_text(window: tauri::WebviewWindow, id: i64) -> Result<bool, String> {
    use std::{fs::OpenOptions, io::Write};
    use tauri_plugin_dialog::DialogExt;
    let message = read(move |db| db.message(id)).await?;
    tauri::async_runtime::spawn_blocking(move || {
        let Some(path) = window
            .dialog()
            .file()
            .set_parent(&window)
            .add_filter("Plain text", &["txt"])
            .set_file_name("message.txt")
            .blocking_save_file()
        else {
            return Ok(false);
        };
        let path = path.into_path().map_err(|_| "Choose a local file.")?;
        let mut file = OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(path)
            .map_err(|_| "Could not create this file. Choose a new filename.")?;
        write!(
            file,
            "From: {}\nTo: {}\nSubject: {}\nDate: {}\n\n{}",
            message.sender, message.recipient, message.subject, message.date, message.body
        )
        .map_err(|_| "Could not save the message.")?;
        Ok(true)
    })
    .await
    .map_err(|_| "Could not open the save dialog.")?
}

#[tauri::command]
async fn export_theme(
    window: tauri::WebviewWindow,
    format: String,
    contents: String,
) -> Result<bool, String> {
    use std::{fs::OpenOptions, io::Write};
    use tauri_plugin_dialog::DialogExt;

    if contents.len() > 16000 || !matches!(format.as_str(), "yaml" | "json") {
        return Err("Invalid theme export.".into());
    }
    tauri::async_runtime::spawn_blocking(move || {
        let Some(path) = window
            .dialog()
            .file()
            .set_parent(&window)
            .add_filter("Inkwell theme", &[&format])
            .set_file_name(format!("inkwell-theme.{format}"))
            .blocking_save_file()
        else {
            return Ok(false);
        };
        let path = path.into_path().map_err(|_| "Choose a local theme file.")?;
        // Never replace an existing file, even if the platform dialog permits it.
        let mut file = OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(path)
            .map_err(|error| {
                if error.kind() == std::io::ErrorKind::AlreadyExists {
                    "A file with that name already exists. Pick a new name."
                } else {
                    "Could not create the theme file."
                }
            })?;
        file.write_all(contents.as_bytes())
            .map_err(|_| "Could not write the theme file.")?;
        Ok(true)
    })
    .await
    .map_err(|_| "Could not open the save dialog.".to_owned())?
}

#[tauri::command]
async fn export_calendar(window: tauri::WebviewWindow) -> Result<bool, String> {
    use std::{fs::OpenOptions, io::Write};
    use tauri_plugin_dialog::DialogExt;
    let contents = read(Workspace::export_calendar_ics).await?;
    tauri::async_runtime::spawn_blocking(move || {
        let Some(path) = window
            .dialog()
            .file()
            .set_parent(&window)
            .add_filter("iCalendar", &["ics"])
            .set_file_name("inkwell-calendar.ics")
            .blocking_save_file()
        else {
            return Ok(false);
        };
        let path = path
            .into_path()
            .map_err(|_| "Choose a local calendar file.")?;
        let mut file = OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(path)
            .map_err(|_| "Could not create the calendar file. Choose a new filename.")?;
        file.write_all(contents.as_bytes())
            .map_err(|_| "Could not write the calendar file.")?;
        Ok(true)
    })
    .await
    .map_err(|_| "Could not open the calendar save dialog.".to_owned())?
}

fn main() {
    tauri::Builder::default()
        .plugin(tauri_plugin_dialog::init())
        .setup(|_| {
            launch_outlook_sync()?;
            Ok(())
        })
        .invoke_handler(tauri::generate_handler![
            admin::dashboard,
            geocode::geocode,
            gmail::gmail_account,
            folders,
            mark_folder_read,
            messages,
            workspace_results,
            message,
            set_remote_images,
            load_outlook_html,
            contacts,
            save_contact,
            delete_contact,
            set_contact_avatar,
            plain_draft,
            save_draft,
            delete_plain_draft,
            draft_clipboard,
            open_external_link,
            translate_draft,
            recent_sent_addresses,
            start_inbox_job,
            manage_mail_rules,
            run_mail_rules,
            assistant_control,
            assistant_categories,
            classification_settings,
            inbox_job_status,
            events,
            save_local_event,
            delete_local_event,
            cached_folder_placements,
            apply_local_mail,
            apply_outlook_mail,
            save_message_text,
            export_theme,
            export_calendar
        ])
        .run(tauri::generate_context!())
        .expect("could not launch inkwellr");
}
