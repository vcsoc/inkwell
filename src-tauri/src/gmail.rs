use inkwell_tauri::{vault::Vault, workspace_database};
use rusqlite::{Connection, params};
use serde_json::{Value, json};
use std::{
    io::Write,
    process::{Command, Stdio},
};

const STORE: &str = "Could not access saved mail accounts.";
const WORKER: &str = "Mail worker unavailable. Check the system Python 3 installation.";

#[derive(serde::Deserialize)]
pub struct Request {
    action: String,
    #[serde(default)]
    email: String,
    password: Option<String>,
    settings: Option<Value>,
    message: Option<Value>,
    #[serde(default)]
    offset: u32,
    uid: Option<Value>,
    validity: Option<u32>,
}

fn fetch(request: Value) -> Result<Value, String> {
    let mut child = Command::new("/usr/bin/python3")
        .args(["-I", "-c", include_str!("gmail.py")])
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .spawn()
        .map_err(|_| WORKER)?;
    let sent = child
        .stdin
        .take()
        .ok_or(WORKER)?
        .write_all(request.to_string().as_bytes());
    let result = child.wait_with_output().map_err(|_| WORKER)?;
    if sent.is_err() || !result.status.success() {
        return Err(WORKER.into());
    }
    serde_json::from_slice(&result.stdout).map_err(|_| WORKER.into())
}

fn handle(
    db: &Connection,
    vault: &Vault,
    request: Request,
    read: impl FnOnce(Value) -> Result<Value, String>,
) -> Result<Value, String> {
    db.execute_batch(
        "CREATE TABLE IF NOT EXISTS gmail(email TEXT PRIMARY KEY, secret TEXT NOT NULL)",
    )
    .map_err(|_| STORE)?;
    let email = request.email.trim().to_ascii_lowercase();
    if request.action == "list" || request.action == "remove" {
        if request.action == "remove" {
            db.execute("DELETE FROM gmail WHERE email=?", [&email])
                .map_err(|_| STORE)?;
        }
        let mut stmt = db
            .prepare("SELECT email FROM gmail ORDER BY email")
            .map_err(|_| STORE)?;
        let accounts = stmt
            .query_map([], |r| r.get::<_, String>(0))
            .map_err(|_| STORE)?
            .collect::<Result<Vec<_>, _>>()
            .map_err(|_| STORE)?;
        return Ok(json!(accounts));
    }
    if !email.contains('@') || email.chars().any(char::is_control) {
        return Err("Invalid email address.".into());
    }
    let profile = match request.action.as_str() {
        "add" => {
            let password = request.password.ok_or("Password required")?;
            json!({"email":email,"password":password,"settings":request.settings})
        }
        "read" | "send" => {
            let token: String = db
                .query_row("SELECT secret FROM gmail WHERE email=?", [&email], |r| {
                    r.get(0)
                })
                .map_err(|_| STORE)?;
            if let Some(cipher) = token.strip_prefix("v2:") {
                let saved: Value = serde_json::from_str(&vault.unseal(cipher).map_err(|_| STORE)?)
                    .map_err(|_| STORE)?;
                if saved["email"] != email {
                    return Err(STORE.into());
                }
                saved
            } else {
                json!({"email":email,"password":vault.unseal(&token).map_err(|_|STORE)?})
            }
        }
        _ => return Err("Unknown account action.".into()),
    };
    let mut payload = profile.clone();
    payload["offset"] = json!(request.offset);
    payload["uid"] = json!(request.uid);
    payload["validity"] = json!(request.validity);
    payload["action"] = json!(request.action);
    if request.action == "send" {
        payload["message"] = request.message.ok_or("Message required")?;
    }
    let data = read(payload)?;
    if let Some(error) = data["error"].as_str() {
        return Err(error.into());
    }
    if request.action == "add" {
        db.execute(
            "INSERT INTO gmail VALUES(?,?) ON CONFLICT(email) DO UPDATE SET secret=excluded.secret",
            params![email, format!("v2:{}", vault.seal(&profile.to_string()))],
        )
        .map_err(|_| STORE)?;
    }
    Ok(data)
}

#[tauri::command]
pub async fn gmail_account(request: Request) -> Result<Value, String> {
    tauri::async_runtime::spawn_blocking(move || {
        let path = workspace_database().ok_or(STORE)?;
        let root = path.parent().ok_or(STORE)?;
        let vault = Vault::open(root).map_err(|_| STORE)?;
        let db = Connection::open(root.join("gmail.sqlite3")).map_err(|_| STORE)?;
        handle(&db, &vault, request, fetch)
    })
    .await
    .map_err(|_| WORKER)?
}

#[test]
fn separate_signins() {
    let dir = tempfile::tempdir().unwrap();
    std::fs::write(dir.path().join("vault.key"), fernet::Fernet::generate_key()).unwrap();
    let vault = Vault::open(dir.path()).unwrap();
    let db = Connection::open_in_memory().unwrap();
    let req = |action: &str, email: &str, password: &str| {
        serde_json::from_value(json!({"action":action,"email":email,"password":password})).unwrap()
    };
    for (email, p) in [
        ("first@gmail.com", "aaaaaaaabbbbbbbb"),
        ("second@gmail.com", "ccccccccdddddddd"),
    ] {
        handle(&db, &vault, req("add", email, p), |_| {
            Ok(json!({"rows":[]}))
        })
        .unwrap();
    }
    assert!(
        handle(
            &db,
            &vault,
            req("add", "first@gmail.com", "xxxxxxxxxxxxxxxx"),
            |_| Ok(json!({"error":"denied"}))
        )
        .is_err()
    );
    handle(&db, &vault, req("read", "first@gmail.com", ""), |v| {
        assert_eq!(v["password"], "aaaaaaaabbbbbbbb");
        Ok(json!({}))
    })
    .unwrap();
    assert_eq!(
        handle(
            &db,
            &vault,
            req("remove", "first@gmail.com", ""),
            |_| panic!()
        )
        .unwrap(),
        json!(["second@gmail.com"])
    );
}
