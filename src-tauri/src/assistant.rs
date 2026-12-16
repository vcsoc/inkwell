use crate::{assistant_browser as browser, assistant_model as model};
use inkwell_tauri::{Workspace, workspace_database};
use serde::{Deserialize, Serialize};
use std::{
    collections::{BTreeMap, BTreeSet},
    path::{Path, PathBuf},
    sync::{
        Arc, Mutex, OnceLock,
        atomic::{AtomicBool, Ordering},
    },
    thread,
    time::Duration,
};

#[derive(Clone, Serialize, Deserialize, Default)]
pub struct Snapshot {
    enabled: bool,
    setup: bool,
    status: String,
    jobs: Vec<Job>,
    #[serde(default)]
    unsubscribed: BTreeMap<String, i64>,
}

impl Snapshot {
    fn record_confirmation(&mut self, index: usize) {
        let job = &self.jobs[index];
        if job.state != "confirmed" {
            return;
        }
        // Older history stored only the display title and UTC activity log.
        let sender = job
            .sender
            .as_deref()
            .or_else(|| job.title.split_once(" — ").map(|p| p.0));
        let Some(sender) = sender else {
            return;
        };
        let address = sender
            .trim()
            .strip_suffix('>')
            .and_then(|s| s.rsplit_once('<').map(|p| p.1))
            .unwrap_or(sender)
            .trim()
            .to_lowercase();
        if !address.contains('@') || address.chars().any(char::is_whitespace) {
            return;
        }
        let timestamp = job
            .log
            .last()
            .and_then(|line| line.get(..19))
            .and_then(|date| chrono::NaiveDateTime::parse_from_str(date, "%Y-%m-%d %H:%M:%S").ok())
            .map_or(0, |date| date.and_utc().timestamp());
        let saved = self.unsubscribed.entry(address).or_default();
        *saved = (*saved).max(timestamp);
    }
}
#[derive(Clone, Serialize, Deserialize)]
struct Job {
    id: u64,
    message_id: i64,
    title: String,
    #[serde(default)]
    sender: Option<String>,
    state: String,
    log: Vec<String>,
    #[serde(skip)]
    cancel: Arc<AtomicBool>,
    #[serde(skip)]
    review_url: Option<String>,
}
impl Job {
    fn active(&self) -> bool {
        matches!(
            self.state.as_str(),
            "queued" | "running" | "paused" | "review" | "held"
        )
    }
    fn note(&mut self, text: &str) {
        let now = chrono::DateTime::<chrono::Utc>::from(std::time::SystemTime::now());
        self.log
            .push(format!("{}  {}", now.format("%Y-%m-%d %H:%M:%S UTC"), text));
    }
}
struct Manager {
    path: PathBuf,
    snapshot: Snapshot,
    worker: bool,
    setup_cancel: Arc<AtomicBool>,
}
static MANAGER: OnceLock<Mutex<Manager>> = OnceLock::new();
fn state() -> Result<std::sync::MutexGuard<'static, Manager>, String> {
    let path = workspace_database().ok_or("No workspace available.")?;
    let mutex = MANAGER.get_or_init(|| {
        let mut snapshot: Snapshot = std::fs::read(path.with_file_name("assistant-history.json"))
            .ok()
            .and_then(|data| serde_json::from_slice(&data).ok())
            .unwrap_or_default();
        if snapshot.setup {
            snapshot.enabled = false;
            snapshot.setup = false;
            snapshot.status = "Setup interrupted. Enable to resume.".into();
        }
        for index in 0..snapshot.jobs.len() {
            snapshot.record_confirmation(index);
        }
        for job in &mut snapshot.jobs {
            if job.active() {
                job.state = "interrupted".into();
                job.note("Application closed. Verify subscription status before retrying.");
            }
        }
        Mutex::new(Manager {
            path,
            snapshot,
            worker: false,
            setup_cancel: Arc::default(),
        })
    });
    mutex
        .lock()
        .map_err(|_| "Assistant state unavailable.".into())
}
impl Manager {
    fn save(&self) -> Result<(), String> {
        let parent = self.path.parent().ok_or("No workspace folder.")?;
        let mut file = tempfile::NamedTempFile::new_in(parent)
            .map_err(|_| "Cannot create private assistant history.")?;
        serde_json::to_writer(file.as_file_mut(), &self.snapshot)
            .map_err(|_| "Cannot write assistant history.")?;
        file.persist(parent.join("assistant-history.json"))
            .map_err(|_| "Cannot save assistant history.")?;
        Ok(())
    }
}
fn change(id: u64, update: impl FnOnce(&mut Job)) -> Result<(), String> {
    let mut manager = state()?;
    let index = manager
        .snapshot
        .jobs
        .iter()
        .position(|j| j.id == id)
        .ok_or("Job not found.")?;
    update(&mut manager.snapshot.jobs[index]);
    manager.snapshot.record_confirmation(index);
    manager.save()
}
fn note(id: u64, text: &str) -> Result<(), String> {
    change(id, |j| j.note(text))
}
fn checkpoint(id: u64) -> Result<(), String> {
    loop {
        let waiting = {
            let manager = state()?;
            let job = manager
                .snapshot
                .jobs
                .iter()
                .find(|j| j.id == id)
                .ok_or("Job not found.")?;
            if !manager.snapshot.enabled || job.cancel.load(Ordering::Acquire) {
                return Err("Stopped. Requests already sent cannot be undone.".into());
            }
            matches!(job.state.as_str(), "paused" | "review")
        };
        if !waiting {
            return Ok(());
        }
        thread::sleep(Duration::from_millis(150));
    }
}
fn host(raw: &str) -> Result<String, String> {
    let url = reqwest::Url::parse(raw).map_err(|_| "Invalid unsubscribe address.")?;
    if url.scheme() != "https"
        || !url.username().is_empty()
        || url.password().is_some()
        || url.port().is_some()
    {
        return Err("Unsafe unsubscribe address.".into());
    }
    Ok(url.host_str().ok_or("Missing destination.")?.to_owned())
}
fn sender_domain(sender: &str) -> String {
    sender
        .rsplit_once('@')
        .map(|(_, domain)| domain.trim().trim_end_matches('>').to_ascii_lowercase())
        .unwrap_or_default()
}
fn verified(text: &str) -> bool {
    let text = text.to_lowercase();
    [
        "you have been unsubscribed",
        "you've been unsubscribed",
        "you are now unsubscribed",
        "successfully unsubscribed",
        "unsubscribe successful",
        "you will no longer receive",
        "has been unsubscribed",
        "removed from our mailing list",
    ]
    .iter()
    .any(|phrase| text.contains(phrase))
        && ![
            "if you",
            "could not unsubscribe",
            "unable to unsubscribe",
            "not been unsubscribed",
            "unsubscribe failed",
            "please confirm",
            "confirm your unsubscription",
        ]
        .iter()
        .any(|phrase| text.contains(phrase))
}
fn process(job: &Job, path: &Path) -> Result<(), String> {
    let id = job.id;
    checkpoint(id)?;
    let msg = Workspace::open(path)
        .and_then(|db| db.message(job.message_id).map_err(Into::into))
        .map_err(|_| "Could not read the selected email.")?;
    if format!("{} — {}", msg.sender, msg.subject) != job.title {
        return Err("Message changed. Select it again.".into());
    }
    note(
        id,
        "Searching the email for unsubscribe links. No images or scripts loaded.",
    )?;
    let mut actions = browser::links(msg.html_body.as_deref().unwrap_or_default());
    for line in msg
        .body
        .lines()
        .filter(|line| line.to_lowercase().contains("unsubscribe"))
    {
        for word in line.split([' ', '\t', '<', '>', '(', ')', '[', ']', '"']) {
            let raw = word.trim_end_matches(['.', ',', ';']);
            if raw.starts_with("https://")
                && raw.to_lowercase().contains("unsub")
                && host(raw).is_ok()
                && !actions.iter().any(|a| a.url == raw)
            {
                actions.push(browser::Action {
                    label: "Unsubscribe".into(),
                    url: raw.into(),
                    post: None,
                });
            }
        }
    }
    let excerpt = msg
        .body
        .lines()
        .filter(|line| line.to_ascii_lowercase().contains("unsubscribe"))
        .flat_map(str::split_whitespace)
        .filter(|word| !word.contains("://") && !word.contains('@'))
        .take(50)
        .collect::<Vec<_>>()
        .join(" ");
    let mut context = format!(
        "Email subject: {}. Unsubscribe section: {}",
        msg.subject.chars().take(200).collect::<String>(),
        excerpt.chars().take(500).collect::<String>()
    );
    let mut seen = BTreeSet::new();
    let mut domain = sender_domain(&msg.sender);
    if actions.is_empty()
        && !domain.is_empty()
        && domain.contains('.')
        && domain
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b == b'.' || b == b'-')
    {
        let site = format!("https://{domain}/");
        change(id, |j| {
            if !j.cancel.load(Ordering::Acquire) {
                j.review_url = Some(site.clone());
                j.state = "review".into();
                j.note(&format!("No direct link. Approve a search of {domain}'s public homepage for an unsubscribe option."));
            }
        })?;
        checkpoint(id)?;
        let page = browser::visit(&site, None, &job.cancel, |line| {
            let _ = note(id, &line);
        })?;
        actions = page.actions;
        context = page.text.chars().take(900).collect();
    }
    for _ in 0..5 {
        checkpoint(id)?;
        actions.retain(|a| !seen.contains(&(a.url.clone(), a.post.is_some())));
        actions.truncate(12);
        if actions.is_empty() {
            return Err(
                "No further safe unsubscribe links or forms. Manual review required.".into(),
            );
        }
        let choices = actions.iter().map(|a| a.label.clone()).collect::<Vec<_>>();
        note(
            id,
            &format!("Local assistant reviewing {} candidate(s).", choices.len()),
        )?;
        let index = model::choose(&context, &choices, &job.cancel)?
            .ok_or("The assistant could not identify an unambiguous unsubscribe action.")?;
        let action = actions.get(index).ok_or("Invalid assistant choice.")?;
        let target = host(&action.url)?;
        let other =
            domain.is_empty() || (target != domain && !target.ends_with(&format!(".{domain}")));
        change(id, |j| {
            j.review_url = Some(action.url.clone());
            j.note(&format!(
                "Selected {} on {target}.",
                if action.post.is_some() {
                    "unsubscribe form"
                } else {
                    "unsubscribe link"
                }
            ));
            if other && !j.cancel.load(Ordering::Acquire) {
                j.state = "review".into();
                j.note(&format!(
                    "Different domain. Approve before contacting {target}."
                ));
            }
        })?;
        checkpoint(id)?;
        seen.insert((action.url.clone(), action.post.is_some()));
        let page = browser::visit(&action.url, action.post.as_deref(), &job.cancel, |line| {
            let _ = note(id, &line);
        })?;
        checkpoint(id)?;
        domain = host(&page.url)?;
        if verified(&page.text) {
            note(id, "The site displayed an unsubscribe confirmation.")?;
            return Ok(());
        }
        note(
            id,
            "No confirmation yet. Searching this page for another unsubscribe step.",
        )?;
        context = page.text.chars().take(1400).collect();
        actions = page.actions;
    }
    Err("Step limit reached. Unsubscription was not confirmed.".into())
}
fn worker() {
    loop {
        let (job, path) = {
            let Ok(mut manager) = state() else { return };
            let Some(job) = manager
                .snapshot
                .jobs
                .iter_mut()
                .find(|j| j.state == "queued")
            else {
                manager.worker = false;
                return;
            };
            job.state = "running".into();
            job.note("Review started.");
            (job.clone(), manager.path.clone())
        };
        let outcome = process(&job, &path);
        let _ = change(job.id, |j| {
            if j.cancel.load(Ordering::Acquire) {
                j.state = "stopped".into();
                j.note("Stopped. Check any request already sent.");
            } else if let Err(reason) = outcome {
                j.state = "unconfirmed".into();
                j.note(&reason);
            } else {
                j.state = "confirmed".into();
            }
        });
    }
}

pub fn activity() -> Result<serde_json::Value, String> {
    let manager = state()?;
    let jobs = &manager.snapshot.jobs;
    Ok(
        serde_json::json!({"enabled":manager.snapshot.enabled,"setup":manager.snapshot.setup,"active":jobs.iter().filter(|j|j.active()).count(),"confirmed":jobs.iter().filter(|j|j.state=="confirmed").count(),"total":jobs.len()}),
    )
}
pub fn enabled() -> Result<bool, String> {
    Ok(state()?.snapshot.enabled)
}

pub fn control(command: &str, ids: Vec<i64>, job_id: Option<u64>) -> Result<Snapshot, String> {
    let mut manager = state()?;
    match command {
        "status" => return Ok(manager.snapshot.clone()),
        "enable" => {
            if manager.snapshot.setup || manager.snapshot.enabled {
                return Ok(manager.snapshot.clone());
            }
            manager.setup_cancel = Arc::default();
            let cancel = manager.setup_cancel.clone();
            manager.snapshot.setup = true;
            manager.snapshot.status = "Checking local model and runtime...".into();
            thread::spawn(move || {
                let outcome = model::setup(&cancel, |message| {
                    if let Ok(mut m) = state() {
                        m.snapshot.status = message;
                    }
                });
                if let Ok(mut m) = state() {
                    m.snapshot.setup = false;
                    m.snapshot.enabled = outcome.is_ok() && !cancel.load(Ordering::Acquire);
                    m.snapshot.status = if m.snapshot.enabled {
                        "Ready · Qwen3 4B on this device".into()
                    } else {
                        outcome.err().unwrap_or_else(|| "Setup cancelled.".into())
                    };
                    if let Err(reason) = m.save() {
                        m.snapshot.enabled = false;
                        m.snapshot.status = reason;
                    }
                }
            });
        }
        "start" => {
            if !manager.snapshot.enabled {
                return Err("Enable Inkwell AI Assistant in Settings > Plugins first.".into());
            }
            if ids.is_empty() || ids.len() > 500 {
                return Err("Choose between 1 and 500 messages.".into());
            }
            let workspace = Workspace::open(&manager.path).map_err(|e| e.to_string())?;
            let mut next = manager.snapshot.jobs.last().map_or(1, |job| job.id + 1);
            let mut batch = Vec::new();
            for message_id in ids.into_iter().collect::<BTreeSet<_>>() {
                if manager
                    .snapshot
                    .jobs
                    .iter()
                    .any(|j| j.active() && j.message_id == message_id)
                {
                    continue;
                }
                let msg = workspace
                    .message(message_id)
                    .map_err(|_| "Message no longer available.")?;
                let mut job = Job {
                    id: next,
                    message_id,
                    title: format!("{} — {}", msg.sender, msg.subject),
                    sender: Some(msg.sender),
                    state: "queued".into(),
                    log: vec![],
                    cancel: Arc::default(),
                    review_url: None,
                };
                job.note("Queued by user.");
                batch.push(job);
                next += 1;
            }
            manager.snapshot.jobs.extend(batch);
            if !manager.worker {
                manager.worker = true;
                thread::spawn(worker);
            }
        }
        "pause_all" | "resume_all" => {
            for job in &mut manager.snapshot.jobs {
                if command == "pause_all" && matches!(job.state.as_str(), "running" | "queued") {
                    job.state = if job.state == "running" {
                        "paused"
                    } else {
                        "held"
                    }
                    .into();
                    job.note("Batch paused before next step.");
                } else if command == "resume_all" && matches!(job.state.as_str(), "paused" | "held")
                {
                    job.state = if job.state == "paused" {
                        "running"
                    } else {
                        "queued"
                    }
                    .into();
                    job.note("Batch resumed.");
                }
            }
            if command == "resume_all" && !manager.worker && manager.snapshot.enabled {
                manager.worker = true;
                thread::spawn(worker);
            }
        }
        "stop" | "stop_all" | "disable" => {
            if command == "disable" {
                manager.setup_cancel.store(true, Ordering::Release);
                manager.snapshot.enabled = false;
                manager.snapshot.status = "Disabled".into();
            }
            for job in manager
                .snapshot
                .jobs
                .iter_mut()
                .filter(|j| j.active() && (command != "stop" || Some(j.id) == job_id))
            {
                job.cancel.store(true, Ordering::Release);
                job.state = "stopped".into();
                job.note("Stop requested. Requests already sent cannot be undone.");
            }
        }
        "pause" | "resume" | "approve" | "open" => {
            let job = manager
                .snapshot
                .jobs
                .iter_mut()
                .find(|j| Some(j.id) == job_id)
                .ok_or("Job not found.")?;
            match (command, job.state.as_str()) {
                ("pause", "running") => {
                    job.state = "paused".into();
                    job.note("Pause requested before next step.");
                }
                ("resume", "paused") | ("approve", "review") => {
                    job.state = "running".into();
                    job.note("User authorized continuation.");
                }
                ("open", "review" | "paused" | "unconfirmed") => {
                    let url = job
                        .review_url
                        .as_ref()
                        .ok_or("Link unavailable after restart.")?;
                    host(url)?;
                    open::that_detached(url).map_err(|_| "Could not open browser.")?;
                    job.note("Opened link for user review in external browser.");
                }
                _ => return Err("Job state changed. Refresh the monitor.".into()),
            }
        }
        "clear" => manager.snapshot.jobs.retain(Job::active),
        _ => return Err("Unknown assistant operation.".into()),
    }
    manager.save()?;
    Ok(manager.snapshot.clone())
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn confirmation_requires_positive_evidence() {
        assert!(verified("You have been unsubscribed from this newsletter."));
        for text in [
            "Please confirm your unsubscription",
            "If you have been unsubscribed, click here.",
            "Not found",
            "You have not been unsubscribed.",
        ] {
            assert!(!verified(text));
        }
    }
    #[test]
    fn confirmed_sender_survives_history_clear() {
        let mut state: Snapshot = serde_json::from_value(serde_json::json!({"enabled":false,"setup":false,"status":"", "jobs":[
            {"id":1,"message_id":2,"title":"Promo <Offers@example.test> — News","state":"confirmed","log":["2026-01-02 00:00:00 UTC  Confirmed"]},
            {"id":2,"message_id":3,"title":"other@example.test — News","state":"unconfirmed","log":[]}
        ]})).unwrap();
        state.record_confirmation(0);
        state.record_confirmation(1);
        state.jobs.clear();
        let saved: Snapshot = serde_json::from_slice(&serde_json::to_vec(&state).unwrap()).unwrap();
        assert_eq!(saved.unsubscribed.len(), 1);
        assert_eq!(saved.unsubscribed["offers@example.test"], 1767312000);
    }
    #[test]
    fn history_excludes_private_navigation_tokens() {
        let job = Job {
            id: 1,
            message_id: 12,
            title: "Sample".into(),
            sender: None,
            state: "review".into(),
            log: vec![],
            cancel: Arc::default(),
            review_url: Some("https://example.test/unsubscribe?token=private".into()),
        };
        assert!(!serde_json::to_string(&job).unwrap().contains("token"));
        assert!(job.active());
        assert!(host("https://name:pw@example.test/").is_err());
        assert_eq!(sender_domain("Example <info@example.test>"), "example.test");
    }
}
