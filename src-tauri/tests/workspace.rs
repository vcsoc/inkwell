use inkwell_tauri::{PAGE_SIZE, SCHEMA, StoreError, Workspace};
use rusqlite::Connection;
use tempfile::tempdir;

#[test]
fn refuses_missing_and_incompatible_stores_without_creating_or_migrating() {
    let dir = tempdir().unwrap();
    let path = dir.path().join("inkwell.db");
    assert!(matches!(Workspace::open(&path), Err(StoreError::Missing)));
    assert!(!path.exists());
    let writer = Connection::open(&path).unwrap();
    writer
        .pragma_update(None, "user_version", SCHEMA + 1)
        .unwrap();
    assert!(matches!(
        Workspace::open(&path),
        Err(StoreError::Unsupported(23))
    ));
    let version: i64 = writer
        .pragma_query_value(None, "user_version", |row| row.get(0))
        .unwrap();
    assert_eq!(version, SCHEMA + 1);
}

#[test]
fn remote_image_permission_is_per_message_persistent_and_revocable() {
    let dir = tempdir().unwrap();
    let path = dir.path().join("inkwell.db");
    let writer = Connection::open(&path).unwrap();
    writer
        .execute_batch(
            "PRAGMA user_version=22;
         PRAGMA foreign_keys=ON;
         CREATE TABLE messages(id INTEGER PRIMARY KEY, folder TEXT, sender TEXT, recipient TEXT,
           subject TEXT, body TEXT, date TEXT, html_body TEXT);
         INSERT INTO messages VALUES (1,'inbox','A','B','First','Text','','<p>HTML</p>'),
            (2,'inbox','A','B','Second','Text','','<p>HTML</p>'),
            (3,'inbox','A','B','Plain','Text','',NULL),
            (4,'drafts','A','B','Draft','Text','','<p>HTML</p>');",
        )
        .unwrap();
    let html = "<p>HTML</p>";
    let read = |id| Workspace::open(&path).unwrap().message(id).unwrap();
    assert_eq!(read(1).html_body.as_deref(), Some(html));
    assert!(!read(1).allow_remote_images);
    assert!(!read(2).allow_remote_images);
    assert!(Workspace::set_remote_images(&path, 1, "stale", true).is_err());
    assert!(Workspace::set_remote_images(&path, 3, html, true).is_err());
    assert!(Workspace::set_remote_images(&path, 4, html, true).is_err());
    assert!(Workspace::set_remote_images(&path, 9, html, true).is_err());
    Workspace::set_remote_images(&path, 1, html, true).unwrap();
    assert!(read(1).allow_remote_images);
    assert!(!read(2).allow_remote_images);
    Workspace::set_remote_images(&path, 1, html, false).unwrap();
    assert!(!read(1).allow_remote_images);
    Workspace::set_remote_images(&path, 1, html, true).unwrap();
    writer
        .execute_batch(
            "DELETE FROM messages WHERE id=1;
        INSERT INTO messages VALUES (1,'inbox','A','B','Replacement','Text','','<p>HTML</p>');",
        )
        .unwrap();
    assert!(!read(1).allow_remote_images);
}

#[test]
fn folder_roles_and_cached_unread_match_exact_folder_placement() {
    let dir = tempdir().unwrap();
    let path = dir.path().join("inkwell.db");
    let writer = Connection::open(&path).unwrap();
    writer.execute_batch(
        "PRAGMA user_version=22;
         PRAGMA journal_mode=WAL;
         CREATE TABLE accounts(id INTEGER PRIMARY KEY, email TEXT);
         CREATE TABLE remote_folders(id INTEGER PRIMARY KEY, account_id INTEGER, path TEXT,
             well_known TEXT, remote_id TEXT, parent_remote_id TEXT, unread_count INTEGER DEFAULT 999);
         CREATE TABLE local_folders(id INTEGER PRIMARY KEY, name TEXT, parent TEXT);
         CREATE TABLE messages(id INTEGER PRIMARY KEY, folder TEXT, sender TEXT DEFAULT 'A',
             subject TEXT DEFAULT 'Title', date TEXT DEFAULT '', unread INTEGER, starred INTEGER DEFAULT 0,
             remote_folder_id INTEGER, local_destination_id INTEGER, local_folder_override INTEGER);
         INSERT INTO accounts VALUES (1,'account@example.test');
         INSERT INTO remote_folders(id,account_id,path,well_known,remote_id,parent_remote_id) VALUES
           (10,1,'Incoming','inbox','in',''), (11,1,'Old mail','archive','arch',''),
           (12,1,'Old mail / Spam','', 'child','arch'), (13,1,'Outgoing','sentitems','sent',''),
           (14,1,'Borradores','drafts','draft',''), (15,1,'Spam','junkemail','junk',''),
           (16,1,'Deleted','deleteditems','trash',''), (17,1,'Pending','outbox','out',''),
           (18,1,'Mystery','unrecognized','misc',''), (19,1,'Trash',NULL,'custom','');
         INSERT INTO local_folders VALUES (1,'Archive','remote:11'), (2,'Child','local-1'), (3,'Empty','inbox');
         INSERT INTO messages(id,folder,unread,starred,remote_folder_id,local_destination_id,local_folder_override) VALUES
           (1,'inbox',1,0,10,NULL,0),
           (2,'remote',1,1,10,11,1),
           (3,'local-1',1,0,11,NULL,1),
           (4,'remote',1,0,11,NULL,1),
           (5,'remote',1,1,12,NULL,0),
           (6,'remote',0,1,11,NULL,0),
           (7,'remote',1,1,13,11,0),
           (8,'sent',1,0,13,NULL,0),
           (9,'trash',1,1,13,11,1),
           (10,'drafts',1,0,NULL,NULL,0),
           (11,'archive',1,0,11,NULL,0),
           (12,'local-2',1,0,NULL,NULL,1),
           (13,'remote',1,0,15,NULL,0),
           (14,'inbox',1,0,10,11,1);",
    ).unwrap();
    let db = Workspace::open(&path).unwrap();
    let folders = db.folders().unwrap();
    let expected = [
        ("inbox", 2, Some("inbox")),
        ("starred", 3, None),
        ("sent", 2, Some("sent")),
        ("drafts", 1, Some("drafts")),
        ("archive", 4, Some("archive")),
        ("trash", 1, Some("trash")),
        ("remote:10", 1, Some("inbox")),
        ("remote:11", 3, Some("archive")),
        ("remote:12", 1, None),
        ("remote:13", 1, Some("sent")),
        ("remote:14", 0, Some("drafts")),
        ("remote:15", 1, Some("junk")),
        ("remote:16", 0, Some("trash")),
        ("remote:17", 0, Some("outbox")),
        ("remote:18", 0, None),
        ("remote:19", 0, None),
        ("local-1", 1, None),
        ("local-2", 1, None),
        ("local-3", 0, None),
    ];
    assert_eq!(folders.len(), expected.len());
    for (key, unread, role) in expected {
        let folder = folders.iter().find(|folder| folder.key == key).unwrap();
        assert_eq!(folder.unread, unread, "{key}");
        assert_eq!(folder.role.as_deref(), role, "{key}");
        let page = db.messages(key, "", 0).unwrap();
        assert!(!page.more);
        assert_eq!(
            page.rows.iter().filter(|row| row.unread).count() as u64,
            unread,
            "{key} badge must match its exact-folder view"
        );
    }
    let serialized =
        serde_json::to_value(folders.iter().find(|f| f.key == "remote:15").unwrap()).unwrap();
    assert_eq!(
        serialized,
        serde_json::json!({"key":"remote:15", "label":"Spam", "account":"account@example.test", "unread":1, "role":"junk", "parent":null})
    );
    assert_eq!(
        folders
            .iter()
            .find(|f| f.key == "local-2")
            .unwrap()
            .parent
            .as_deref(),
        Some("local-1")
    );
    writer
        .execute("UPDATE messages SET unread=0 WHERE id=2", [])
        .unwrap();
    let folders = db.folders().unwrap();
    assert_eq!(
        folders
            .iter()
            .find(|f| f.key == "remote:11")
            .unwrap()
            .unread,
        2
    );
    assert_eq!(
        folders.iter().find(|f| f.key == "archive").unwrap().unread,
        3
    );
}

#[test]
fn reads_bookmarked_folders_and_existing_wal_without_mutating_the_store() {
    let dir = tempdir().unwrap();
    let path = dir.path().join("inkwell.db");
    let writer = Connection::open(&path).unwrap();
    writer.execute_batch(
        "PRAGMA user_version=22;
         PRAGMA journal_mode=WAL;
         CREATE TABLE accounts(id INTEGER, email TEXT);
         CREATE TABLE remote_folders(id INTEGER, account_id INTEGER, path TEXT, well_known TEXT, remote_id TEXT, parent_remote_id TEXT);
         CREATE TABLE local_folders(id INTEGER, name TEXT, parent TEXT);
         CREATE TABLE contacts(id INTEGER PRIMARY KEY, name TEXT, email TEXT, company TEXT, notes TEXT);
         CREATE TABLE address_history(address TEXT PRIMARY KEY COLLATE NOCASE,name TEXT,last_used TEXT);
         CREATE TABLE settings(key TEXT PRIMARY KEY,value TEXT);
         CREATE TABLE outlook_calendars(id INTEGER PRIMARY KEY,selected INTEGER,removed INTEGER);
         CREATE TABLE events(id INTEGER PRIMARY KEY, title TEXT, start TEXT, end TEXT, location TEXT, notes TEXT DEFAULT '', all_day INTEGER DEFAULT 0, timezone TEXT DEFAULT 'UTC', recurrence TEXT DEFAULT '{}', provider_account_id INTEGER, provider_event_id TEXT, provider_calendar_id INTEGER);
         CREATE TABLE messages(id INTEGER PRIMARY KEY, folder TEXT, sender TEXT, recipient TEXT,
           subject TEXT, body TEXT, date TEXT, unread INT, starred INT, remote_folder_id INT,
           local_destination_id INT, local_folder_override INT);
         INSERT INTO accounts VALUES (1,'account@example.test');
         INSERT INTO remote_folders VALUES (2,1,'Archive','archive','a',''), (3,1,'Inbox','inbox','b',''), (4,1,'Archive/Child','','c','a');
         INSERT INTO local_folders VALUES (1,'Working','archive');
         INSERT INTO contacts VALUES (1,'First','first@example.test','Example','');
         INSERT INTO events(id,title,start,end,location) VALUES (1,'Event','2026-01-01T09:00:00-05:00','2026-01-01T10:00:00-05:00','Here');
         INSERT INTO messages VALUES
           (1,'remote','A','B','100% done','<script>literal text</script>','2026-01-01',1,0,2,NULL,0),
           (2,'remote','A','B','Inbox to archive','Other','2026-01-01',0,1,3,2,1),
           (3,'trash','A','B','Hidden','Other','2026-01-01',0,1,3,NULL,1),
           (4,'drafts','A','B','Draft','Untouched','2026-01-01',0,0,NULL,NULL,0),
           (5,'remote','A','B','Child copy','Ticket #tag','2026-01-01',0,0,4,NULL,0),
           (6,'local-1','A','B','Local child','Other','2026-01-01',0,0,NULL,NULL,0);
         ALTER TABLE messages ADD COLUMN html_body TEXT;
         ALTER TABLE messages ADD COLUMN tags TEXT NOT NULL DEFAULT '[]';
         ALTER TABLE messages ADD COLUMN cc TEXT NOT NULL DEFAULT '';
         ALTER TABLE messages ADD COLUMN bcc TEXT NOT NULL DEFAULT '';
         UPDATE messages SET tags='[\"Straße\",\"Tag\"]' WHERE id=1;
         UPDATE messages SET cc='cc-only@example.test' WHERE id=5;"
    ).unwrap();
    let db = Workspace::open(&path).unwrap();
    let folders = db.folders().unwrap();
    assert!(folders.iter().any(|folder| folder.key == "remote:2"));
    assert!(folders.iter().any(|folder| folder.key == "local-1"));
    let archive = db.messages("archive", "", 0).unwrap();
    assert_eq!(archive.rows.len(), 2);
    assert!(archive.rows.iter().all(|row| row.has_attachments.is_none()));
    assert!(archive.rows.iter().all(|row| !row.flagged && !row.pinned));
    inkwell_tauri::ensure_message_pin_status(&writer).unwrap();
    writer
        .execute_batch(
            "ALTER TABLE messages ADD COLUMN flagged INTEGER NOT NULL DEFAULT 0;
             UPDATE messages SET flagged=1 WHERE id=1;
             INSERT INTO message_pin_status VALUES (2,1),(6,0);",
        )
        .unwrap();
    writer
        .execute_batch(
            "CREATE TABLE message_attachment_status(
            message_id INTEGER PRIMARY KEY REFERENCES messages(id) ON DELETE CASCADE,
            present INTEGER NOT NULL CHECK(present IN (0,1)));
         INSERT INTO message_attachment_status VALUES (1,1),(2,0);
         PRAGMA ignore_check_constraints=ON;
         INSERT INTO message_attachment_status VALUES (6,'invalid');
         PRAGMA ignore_check_constraints=OFF;",
        )
        .unwrap();
    let archive = db.scoped_messages("archive", "", 0, "subfolders").unwrap();
    assert_eq!(
        archive
            .rows
            .iter()
            .map(|row| (row.id, row.has_attachments))
            .collect::<Vec<_>>(),
        vec![(2, Some(false)), (6, None), (5, None), (1, Some(true))],
    );
    assert_eq!(
        archive
            .rows
            .iter()
            .map(|row| (row.id, row.flagged, row.pinned))
            .collect::<Vec<_>>(),
        vec![
            (2, false, true),
            (6, false, false),
            (5, false, false),
            (1, true, false)
        ],
    );
    let annotations = serde_json::to_value(&archive.rows[0]).unwrap();
    assert_eq!(annotations["flagged"], false);
    assert_eq!(annotations["pinned"], true);
    assert_eq!(db.messages("remote:2", "", 0).unwrap().rows.len(), 2);
    assert_eq!(db.messages("starred", "", 0).unwrap().rows[0].id, 2);
    assert_eq!(db.messages("drafts", "", 0).unwrap().rows[0].id, 4);
    assert_eq!(db.messages("archive", "%", 0).unwrap().rows[0].id, 1);
    assert_eq!(db.message(1).unwrap().body, "<script>literal text</script>");
    writer
        .execute_batch(
            "UPDATE messages SET sender='Example <Sender@example.test>' WHERE id=1;
        UPDATE messages SET sender='sender@example.test' WHERE id=5;
        UPDATE messages SET recipient='sender@example.test' WHERE id=4;",
        )
        .unwrap();
    let from = db
        .scoped_messages("inbox", "from:sender@example.test", 0, "all")
        .unwrap();
    assert_eq!(
        from.rows.iter().map(|row| row.id).collect::<Vec<_>>(),
        vec![5, 1]
    );
    assert!(
        db.messages("archive' OR 1=1 --", "", 0)
            .unwrap()
            .rows
            .is_empty()
    );
    assert_eq!(db.contacts().unwrap().len(), 1);
    assert_eq!(
        db.scoped_messages("archive", "tag:\"STRASSE\"", 0, "subfolders")
            .unwrap()
            .rows[0]
            .id,
        1
    );
    assert_eq!(
        db.scoped_messages("archive", "cc-only@example.test", 0, "subfolders")
            .unwrap()
            .rows[0]
            .id,
        5
    );
    assert_eq!(
        db.scoped_messages("archive", "", 0, "subfolders")
            .unwrap()
            .rows
            .len(),
        4
    );
    assert_eq!(
        db.scoped_messages("inbox", "#tag", 0, "all")
            .unwrap()
            .rows
            .len(),
        2
    );
    assert!(db.messages("archive", "tag:", 0).unwrap().rows.is_empty());

    let mut editor = Workspace::open_for_contacts(&path).unwrap();
    let old = db.contacts().unwrap().pop().unwrap();
    let fixture = "data:image/jpeg;base64,/9j/AA==".to_owned();
    editor
        .set_contact_avatar(old.id, &old.fields.email, Some(fixture.clone()))
        .unwrap();
    assert_eq!(
        db.contacts().unwrap()[0].avatar.as_deref(),
        Some(fixture.as_str())
    );
    assert!(
        editor
            .set_contact_avatar(old.id, "wrong@example.test", None)
            .is_err()
    );
    assert!(
        editor
            .set_contact_avatar(
                old.id,
                &old.fields.email,
                Some("data:image/svg+xml,unsafe".into())
            )
            .is_err()
    );
    let filters = inkwell_tauri::MailFilters {
        starred: true,
        from: Some("2026-01-01".into()),
        ..Default::default()
    };
    assert!(filters.valid());
    assert_eq!(
        db.filtered_messages("archive", "", 0, "folder", &filters)
            .unwrap()
            .rows[0]
            .id,
        2
    );
    let mut updated = old.fields.clone();
    updated.notes = "New note".into();
    editor
        .save_contact(Some(old.id), Some(old.fields.clone()), updated.clone())
        .unwrap();
    assert!(matches!(
        editor.delete_contact(old.id, old.fields),
        Err(StoreError::Conflict)
    ));
    assert_eq!(db.contacts().unwrap()[0].fields.notes, "New note");
    assert_eq!(
        writer
            .query_row(
                "SELECT name FROM address_history WHERE address='first@example.test'",
                [],
                |row| row.get::<_, String>(0)
            )
            .unwrap(),
        "First"
    );
    editor.delete_contact(old.id, updated.clone()).unwrap();
    let new_id = editor.save_contact(None, None, updated).unwrap();
    assert_eq!(db.contacts().unwrap()[0].id, new_id);
    assert_eq!(db.events(None, None).unwrap().len(), 1);
    assert_eq!(
        db.workspace_results("First").unwrap().contacts[0].target,
        "1"
    );
    assert_eq!(
        db.workspace_results("Here").unwrap().events[0].target,
        "2026-01-01"
    );
    assert_eq!(
        db.workspace_results("arch").unwrap().folders[0].target,
        "archive"
    );
    assert!(db.workspace_results("%").unwrap().contacts.is_empty());
    let mut calendar = Workspace::open_for_calendar(&path).unwrap();
    let fields = || inkwell_tauri::calendar::EventFields {
        title: "Local event".into(),
        start: "2026-01-03".into(),
        end: "2026-01-04".into(),
        location: "Here".into(),
        notes: "".into(),
        all_day: true,
        timezone: "UTC".into(),
        recurrence: Default::default(),
    };
    let id = calendar.save_local_event(None, None, fields()).unwrap();
    let ics = db.export_calendar_ics().unwrap();
    assert!(ics.contains("DTSTART:20260101T140000Z\r\n"));
    assert!(ics.contains("DTEND;VALUE=DATE:20260104\r\n"));
    assert!(ics.starts_with("BEGIN:VCALENDAR\r\n") && ics.ends_with("END:VCALENDAR\r\n"));
    let event = db
        .events(Some("2026-01-03"), Some("2026-02-01"))
        .unwrap()
        .pop()
        .unwrap();
    assert_eq!(event.fields.start, "2026-01-03T00:00:00+00:00");
    writer
        .execute(
            "INSERT INTO settings VALUES ('provider_sync_account','1')",
            [],
        )
        .unwrap();
    assert!(calendar.save_local_event(None, None, fields()).is_err());
    assert!(db.events(None, None).unwrap()[1].editable);
    let mut renamed = event.fields.clone();
    renamed.title = "Edited unlinked event".into();
    calendar
        .save_local_event(Some(id), Some(event.fields), renamed)
        .unwrap();
    calendar.set_event_color(id, "#4499aa").unwrap();
    assert_eq!(db.events(None, None).unwrap()[1].color, "#4499aa");
    let mut personal = fields();
    personal.title = "Personal recurrence".into();
    personal.recurrence.frequency = inkwell_tauri::calendar::Frequency::Weekly;
    personal.recurrence.count = 3;
    let personal_id = calendar.create_personal_event(personal).unwrap();
    assert!(personal_id < 0);
    assert_eq!(
        db.workspace_results("Personal recurrence").unwrap().events[0].target,
        "2026-01-03"
    );
    let visible = db.events(Some("2026-01-09"), Some("2026-01-22")).unwrap();
    let starts: Vec<_> = visible
        .iter()
        .map(|event| &event.fields.start[..10])
        .collect();
    assert_eq!(starts, ["2026-01-10", "2026-01-17"]);
    assert!(
        visible
            .iter()
            .all(|event| event.id == personal_id && event.editable)
    );
    assert_eq!(
        visible[1].series_start.as_deref(),
        Some("2026-01-03T00:00:00+00:00")
    );
    let prior = db
        .events(None, None)
        .unwrap()
        .into_iter()
        .find(|event| event.id == personal_id)
        .unwrap()
        .fields;
    let mut amended = fields();
    amended.title = "Edited personal event".into();
    assert!(
        calendar
            .save_local_event(Some(personal_id), Some(prior.clone()), amended)
            .is_ok()
    );
    assert!(calendar.delete_local_event(personal_id, prior).is_err());
    let saved = db
        .events(None, None)
        .unwrap()
        .into_iter()
        .find(|event| event.id == personal_id)
        .unwrap();
    assert_eq!(saved.fields.title, "Edited personal event");
    assert_eq!(
        saved.fields.recurrence.frequency,
        inkwell_tauri::calendar::Frequency::None
    );
    calendar
        .delete_local_event(personal_id, saved.fields)
        .unwrap();
    assert!(
        !db.events(None, None)
            .unwrap()
            .iter()
            .any(|event| event.id == personal_id)
    );
    writer.execute("DELETE FROM settings", []).unwrap();
    let event = db.events(None, None).unwrap().pop().unwrap();
    calendar.delete_local_event(id, event.fields).unwrap();
    assert_eq!(
        writer
            .query_row("SELECT unread FROM messages WHERE id=1", [], |row| row
                .get::<_, i32>(0))
            .unwrap(),
        1
    );
    for _ in 0..PAGE_SIZE + 1 {
        writer.execute("INSERT INTO messages (folder,sender,recipient,subject,body,date,unread,starred,local_folder_override) VALUES ('inbox','A','B','Title','','2026-01-01',0,0,0)", []).unwrap();
    }
    let first = db.messages("inbox", "", 0).unwrap();
    let second = db.messages("inbox", "", PAGE_SIZE).unwrap();
    assert!(first.more);
    assert_eq!(first.rows.len(), PAGE_SIZE as usize);
    assert_eq!(second.rows.len(), 1);
    assert!(!second.more);
    writer
        .execute_batch(
            "UPDATE messages SET subject=' Re: FWD: re[2]:   TITLE ' WHERE id=7;
        UPDATE messages SET subject='Fw: Title' WHERE id=8;",
        )
        .unwrap();
    let grouped = inkwell_tauri::MailFilters {
        threaded: true,
        ..Default::default()
    };
    let threads = db
        .filtered_messages("inbox", "", 0, "folder", &grouped)
        .unwrap();
    assert_eq!(threads.rows.len(), 1);
    assert_eq!(threads.rows[0].thread_count, PAGE_SIZE as usize + 1);
    let members = inkwell_tauri::MailFilters {
        thread: threads.rows[0].thread.clone(),
        ..Default::default()
    };
    let tail = db
        .filtered_messages("inbox", "", PAGE_SIZE, "folder", &members)
        .unwrap();
    assert_eq!(tail.rows.len(), 1);
    assert_eq!(tail.rows[0].id, 7);
    writer
        .execute_batch(
            "UPDATE messages SET sender='Zulu', subject='New topic' WHERE id=7;
        UPDATE messages SET sender='Abel' WHERE id=8;",
        )
        .unwrap();
    for (mode, expected) in [("sender-asc", "A"), ("sender-desc", "Zulu")] {
        let filter = inkwell_tauri::MailFilters {
            grouping: Some(mode.into()),
            ..Default::default()
        };
        let first = db
            .filtered_messages("inbox", "", 0, "folder", &filter)
            .unwrap();
        assert_eq!(first.rows[0].sender, expected);
        let grouped = inkwell_tauri::MailFilters {
            threaded: true,
            ..filter
        };
        let threads = db
            .filtered_messages("inbox", "", 0, "folder", &grouped)
            .unwrap();
        assert_eq!(threads.rows[0].sender, expected);
    }
}
