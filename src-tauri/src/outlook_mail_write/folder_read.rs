//! Snapshot the exact cached view before changing any unread flags.
use super::*;
use inkwell_tauri::{MailFilters, Workspace, mail_local_actions::LocalMailAction};

#[derive(Default, Serialize)]
pub struct Report {
    pub changed: usize,
    pub failed: usize,
    pub errors: Vec<String>,
}

impl Report {
    fn fail(&mut self, error: String) {
        self.failed += 1;
        if !self.errors.contains(&error) {
            self.errors.push(error);
        }
    }
}

pub fn mark(path: &Path, key: &str) -> Result<Report, String> {
    run(path, key, |account| {
        let (client, token) = crate::mail_sync::outlook_access(path, account, "Mail.ReadWrite")?;
        Ok(Graph { client, token })
    })
}

pub(super) fn run<G: Transport>(
    path: &Path,
    key: &str,
    mut authorize: impl FnMut(i64) -> Result<G, String>,
) -> Result<Report, String> {
    let mut db = open(path, true)?;
    // Keep the Workspace reader stable across OFFSET pages and local capability checks.
    // Release this lock before authorizing or contacting any provider.
    let tx = db
        .transaction_with_behavior(TransactionBehavior::Immediate)
        .map_err(db_error)?;
    let workspace = Workspace::open(path).map_err(|e| e.to_string())?;
    if !workspace
        .folders()
        .map_err(db_error)?
        .iter()
        .any(|f| f.key == key)
    {
        return Err("Select an existing mail folder.".into());
    }
    let remote = key
        .strip_prefix("remote:")
        .map(|id| folder(&tx, id.parse().map_err(|_| SELECTION)?))
        .transpose()?;
    let filters = MailFilters {
        unread: true,
        ..Default::default()
    };
    let mut report = Report::default();
    let mut local = Vec::new();
    let mut connected = Vec::new();
    let mut offset = 0u32;
    loop {
        let page = workspace
            .filtered_messages(key, "", offset, "folder", &filters)
            .map_err(db_error)?;
        offset = offset
            .checked_add(page.rows.len() as u32)
            .ok_or(WORKSPACE)?;
        for message in page.rows {
            if message.local {
                local.push(message.id);
            } else if message.outlook_account.is_some() {
                match source(&tx, message.id) {
                    Ok(row) if remote.as_ref().is_some_and(|f| f.account != row.account) => {
                        report.fail(SELECTION.into())
                    }
                    Ok(row) => connected.push(row),
                    Err(error) => report.fail(error),
                }
            } else {
                report.fail("This connected account does not support marking mail as read.".into());
            }
        }
        if !page.more {
            break;
        }
    }
    for ids in local.chunks(500) {
        mark_local(&tx, &workspace, ids, &mut report)?;
    }
    tx.commit().map_err(db_error)?;

    let mut grants = BTreeMap::new();
    for row in connected {
        let grant = grants
            .entry(row.account)
            .or_insert_with(|| authorize(row.account));
        match grant {
            Err(error) => report.fail(error.clone()),
            Ok(graph) => match apply_one(
                &mut db,
                &row,
                remote.as_ref(),
                Operation::FolderRead {
                    starred: key == "starred",
                },
                &mut graph.call(),
            ) {
                Ok(()) => report.changed += 1,
                Err(error) => report.fail(error.message),
            },
        }
    }
    Ok(report)
}

fn mark_local(
    tx: &rusqlite::Transaction<'_>,
    workspace: &Workspace,
    ids: &[i64],
    report: &mut Report,
) -> Result<(), String> {
    // Use the existing local-only validator (including unsafe trigger checks) under
    // our write lock. Split rejected batches so one unsafe row cannot block others.
    let check = workspace.local_mail_capability(&LocalMailAction::SetRead {
        ids: ids.to_vec(),
        read: true,
    });
    if !check.allowed {
        if ids.len() == 1 {
            report.fail(check.reason.unwrap_or_else(|| WORKSPACE.into()));
        } else {
            let (left, right) = ids.split_at(ids.len() / 2);
            mark_local(tx, workspace, left, report)?;
            mark_local(tx, workspace, right, report)?;
        }
        return Ok(());
    }
    let mut update = tx
        .prepare_cached("UPDATE main.messages SET unread=?1 WHERE id=?2 AND unread=1 AND account_id IS NULL AND remote_key IS NULL AND remote_folder_id IS NULL AND local_destination_id IS NULL")
        .map_err(db_error)?;
    for id in ids {
        if update.execute(params![false, id]).map_err(db_error)? != 1 {
            return Err(STALE.into());
        }
        report.changed += 1;
    }
    Ok(())
}
