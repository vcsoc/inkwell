#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

use inkwell_tauri::{
    Folder, MailFilters, Message, MessagePage, StoreError, Workspace,
    calendar::{Event, EventFields},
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
mod local_translation;
mod mail_sync;

#[derive(Clone, Default, serde::Serialize)]
struct InboxJob {
    running: bool,
    pages: usize,
    inserted: usize,
    accounts: usize,
    errors: Vec<String>,
    folder_id: Option<i64>,
}
static INBOX_JOB: std::sync::Mutex<Option<InboxJob>> = std::sync::Mutex::new(None);

#[tauri::command]
fn inbox_job_status() -> Option<InboxJob> {
    INBOX_JOB.lock().ok()?.clone()
}

#[tauri::command]
fn start_inbox_job(folder_id: Option<i64>) -> Result<InboxJob, String> {
    if folder_id.is_some_and(|id| id <= 0) {
        return Err("Choose a connected Outlook folder.".into());
    }
    let path = workspace_database().ok_or_else(|| StoreError::Missing.to_string())?;
    let mut slot = INBOX_JOB
        .lock()
        .map_err(|_| "Inbox import is unavailable.")?;
    if let Some(job) = slot.as_ref().filter(|job| job.running) {
        return if job.folder_id == folder_id {
            Ok(job.clone())
        } else {
            Err("Another Outlook sync is already running.".into())
        };
    }
    let job = InboxJob {
        running: true,
        folder_id,
        ..InboxJob::default()
    };
    *slot = Some(job.clone());
    drop(slot);
    tauri::async_runtime::spawn(async move {
        let result = tauri::async_runtime::spawn_blocking(move || -> Result<(), String> {
            let accounts = if let Some(id) = folder_id {
                vec![mail_sync::outlook_folder(&path, id).map_err(|e| e.to_string())?]
            } else {
                mail_sync::outlook_accounts(&path).map_err(|e| e.to_string())?
            };
            if accounts.is_empty() {
                return Err("No connected Outlook accounts were found.".into());
            }
            if let Ok(mut slot) = INBOX_JOB.lock() {
                if let Some(job) = slot.as_mut() {
                    job.accounts = accounts.len();
                }
            }
            // SQLite has one writer; keep one import lane and leave independent UI reads to the blocking pool.
            for id in accounts {
                let mut previous = mail_sync::SyncReport::default();
                let progress = |page: mail_sync::SyncReport| {
                    if let Ok(mut slot) = INBOX_JOB.lock() {
                        if let Some(job) = slot.as_mut() {
                            job.pages += page.pages - previous.pages;
                            job.inserted += page.inserted - previous.inserted;
                        }
                    }
                    previous = page;
                };
                let result = if let Some(folder) = folder_id {
                    mail_sync::sync_folder(&path, folder, progress)
                } else {
                    mail_sync::sync_inbox(&path, id, progress)
                };
                if let Err(error) = result {
                    if let Ok(mut slot) = INBOX_JOB.lock() {
                        if let Some(job) = slot.as_mut() {
                            job.errors.push(error.to_string());
                        }
                    }
                }
            }
            Ok(())
        })
        .await;
        if let Ok(mut slot) = INBOX_JOB.lock() {
            if let Some(job) = slot.as_mut() {
                if let Err(error) = result
                    .unwrap_or_else(|_| Err("The Inbox import worker stopped unexpectedly.".into()))
                {
                    job.errors.push(error);
                }
                job.running = false;
            }
        }
    });
    Ok(job)
}

#[tauri::command]
async fn translate_draft(text: String, language: String) -> Result<String, String> {
    tauri::async_runtime::spawn_blocking(move || local_translation::translate(&text, &language))
        .await
        .map_err(|_| "Could not start local translation.".to_owned())?
        .map_err(str::to_owned)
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
#[tauri::command]
async fn events(start: Option<String>, end: Option<String>) -> Result<Vec<Event>, String> {
    read(move |workspace| workspace.events(start.as_deref(), end.as_deref())).await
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
    prior: Option<EventFields>,
    fields: EventFields,
    personal: Option<bool>,
) -> Result<i64, String> {
    calendar_write(move |db| {
        if personal == Some(true) && id.is_none() && prior.is_none() {
            db.create_personal_event(fields)
        } else {
            db.save_local_event(id, prior, fields)
        }
    })
    .await
}
#[tauri::command]
async fn delete_local_event(id: i64, prior: EventFields) -> Result<(), String> {
    calendar_write(move |db| db.delete_local_event(id, prior)).await
}

#[tauri::command]
async fn cached_folder_placements(id: i64) -> Result<Vec<(String, String, i64)>, String> {
    read(move |workspace| workspace.cached_folder_placements(id)).await
}

#[tauri::command]
async fn apply_local_mail(
    action: inkwell_tauri::mail_local_actions::LocalMailAction,
) -> Result<inkwell_tauri::mail_local_actions::LocalMailResult, String> {
    tauri::async_runtime::spawn_blocking(move || {
        let path = workspace_database().ok_or(StoreError::Missing)?;
        Workspace::open_for_local_mail(&path)?.apply_local_mail(&action)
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
        .invoke_handler(tauri::generate_handler![
            folders,
            messages,
            workspace_results,
            message,
            set_remote_images,
            contacts,
            save_contact,
            delete_contact,
            set_contact_avatar,
            plain_draft,
            save_draft,
            delete_plain_draft,
            draft_clipboard,
            translate_draft,
            recent_sent_addresses,
            start_inbox_job,
            inbox_job_status,
            events,
            save_local_event,
            delete_local_event,
            cached_folder_placements,
            apply_local_mail,
            save_message_text,
            export_theme,
            export_calendar
        ])
        .run(tauri::generate_context!())
        .expect("could not launch inkwellr");
}
