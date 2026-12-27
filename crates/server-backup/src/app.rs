//! The app's own files: its settings with the themes, the servers it follows without their
//! tokens, the muted threads, and the Claude accounts without their sign-ins.

use std::path::{Path, PathBuf};

use serde_json::{Map, Value, json};
use tern_protocol::backup::{BackupFolders, BackupLeftOutReason as Why};

use crate::agents::Found;
use crate::archive::Item;
use crate::missing::Here;
use crate::places::{APP_ACCOUNTS, APP_MUTED, APP_SERVERS, APP_SETTINGS};
use crate::secrets;

pub const FILES: [&str; 4] = [APP_SETTINGS, APP_SERVERS, APP_MUTED, APP_ACCOUNTS];
/// Programs the user pointed tern at, which tern looks for itself when the setting is gone.
const TOOLS: [&str; 4] = ["xcodePath", "dockerCliPath", "gitCliPath", "nodePath"];

/// Where one of [`FILES`] is on this computer.
pub fn place(folders: &BackupFolders, path: &str) -> PathBuf {
    let folder = if path == APP_ACCOUNTS {
        &folders.data
    } else {
        &folders.config
    };
    Path::new(folder).join(path.trim_start_matches("app/"))
}

pub fn collect(folders: &BackupFolders, found: &mut Found) {
    for path in FILES {
        let from = place(folders, path);
        let text = match std::fs::read(&from) {
            Ok(text) => text,
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => continue,
            Err(_) => {
                found.leave(from.display().to_string(), Why::Unreadable);
                continue;
            }
        };
        let mut removed = Vec::new();
        match clean(path, &text, &mut removed) {
            Some(value) => found
                .items
                .push(Item::bytes(path, value.to_string().into_bytes())),
            None => found.leave(from.display().to_string(), Why::Unreadable),
        }
        for at in removed {
            found.leave(format!("{}: {at}", from.display()), Why::Credential);
        }
    }
}

/// What of one of [`FILES`] may leave a computer or arrive on one, by what each may hold.
pub fn clean(path: &str, text: &[u8], removed: &mut Vec<String>) -> Option<Value> {
    let mut value: Value = serde_json::from_slice(text).ok()?;
    match path {
        APP_SERVERS => servers(&value),
        APP_MUTED => value
            .as_array()?
            .iter()
            .all(Value::is_string)
            .then_some(value),
        APP_ACCOUNTS => accounts(&value),
        _ => {
            // The command `usage.tokens` has a shortcut, not a credential.
            let shortcuts = value.get_mut("keybindings").map(Value::take);
            secrets::json(&mut value, "", removed);
            if let (Some(kept), Some(shortcuts)) = (value.get_mut("keybindings"), shortcuts) {
                *kept = shortcuts;
            }
            value.is_object().then_some(value)
        }
    }
}

/// Only where the servers are. An older tern kept one, with its token beside it.
fn servers(file: &Value) -> Option<Value> {
    let origin = |entry: &Value| {
        let origin = entry["origin"].as_str()?;
        // A user and password in the address would be a credential.
        (!origin.contains('@')).then(|| json!({ "origin": origin }))
    };
    if let Some(only) = origin(file) {
        return Some(json!({ "servers": [only], "active": only["origin"] }));
    }
    let kept: Vec<Value> = file["servers"]
        .as_array()?
        .iter()
        .filter_map(origin)
        .collect();
    let active = kept.iter().any(|entry| entry["origin"] == file["active"]);
    Some(json!({ "servers": kept, "active": active.then(|| file["active"].clone()) }))
}

/// The accounts in their order, each one needing sign-in again (`docs/accounts.md`).
fn accounts(file: &Value) -> Option<Value> {
    let mut kept = Vec::new();
    for account in file["accounts"].as_array()? {
        let mut entry = Map::new();
        for field in ["id", "label", "email", "organization", "plan"] {
            if let Some(value) = account.get(field).filter(|value| value.is_string()) {
                entry.insert(field.into(), value.clone());
            }
        }
        entry.insert("home".into(), json!({ "kind": "signedOut" }));
        kept.push(Value::Object(entry));
    }
    let mut list = json!({ "accounts": kept, "oldSignInsRemoved": true });
    if let Some(home) = file["defaultHome"].as_str() {
        list["defaultHome"] = json!(home);
    }
    Some(list)
}

/// The file's accounts in their order, those signed in on this computer as they are, and then the
/// ones only this computer has. `here` is its list, and `home` whether Claude's own folder
/// comes from the file too.
pub fn join_accounts(file: Value, here: &Value, home: bool) -> Value {
    let Some(known) = here["accounts"].as_array() else {
        return file;
    };
    let brought = file["accounts"].as_array().cloned().unwrap_or_default();
    let is = |one: &Value, other: &Value| one["id"] == other["id"];
    let mut joined: Vec<Value> = Vec::new();
    for account in &brought {
        let same = known.iter().find(|known| is(known, account));
        joined.push(same.unwrap_or(account).clone());
    }
    for account in known {
        if !joined.iter().any(|joined| is(joined, account)) {
            joined.push(account.clone());
        }
    }
    let mut list = here.clone();
    list["accounts"] = json!(joined);
    if let Some(fields) = list.as_object_mut() {
        // The app reads it from the server's settings again.
        fields.shift_remove("homeInUse");
        if home {
            match file.get("defaultHome") {
                Some(home) => fields.insert("defaultHome".into(), home.clone()),
                None => fields.shift_remove("defaultHome"),
            };
        }
    }
    list
}

/// Forgets the programs that are not where the settings say on this computer.
pub fn forget_missing_tools(settings: &mut Value, here: &Here<'_>) {
    if let Some(settings) = settings.as_object_mut() {
        settings.retain(|name, value| {
            !TOOLS.contains(&name.as_str())
                || value.as_str().is_some_and(|path| here.has(path.trim()))
        });
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn servers_lose_their_tokens_and_accounts_their_folders() {
        let mut removed = Vec::new();
        let mut clean =
            |path, value: Value| clean(path, value.to_string().as_bytes(), &mut removed);
        let servers = json!({
            "servers": [
                { "origin": "ws://a", "token": "t" },
                { "origin": "ws://me:pass@b" },
            ],
            "active": "ws://a",
        });
        assert_eq!(
            clean(APP_SERVERS, servers).unwrap(),
            json!({ "servers": [{ "origin": "ws://a" }], "active": "ws://a" })
        );
        assert_eq!(
            clean(APP_SERVERS, json!({ "origin": "ws://a", "token": "t" })).unwrap(),
            json!({ "servers": [{ "origin": "ws://a" }], "active": "ws://a" })
        );
        let accounts = json!({
            "accounts": [{
                "id": "1", "email": "a@example.com", "accessToken": "t",
                "home": { "kind": "profile", "folder": "x" },
            }],
            "defaultHome": "/Users/al/claude", "homeInUse": "/x",
        });
        assert_eq!(
            clean(APP_ACCOUNTS, accounts).unwrap(),
            json!({
                "accounts": [{ "id": "1", "email": "a@example.com", "home": { "kind": "signedOut" } }],
                "oldSignInsRemoved": true,
                "defaultHome": "/Users/al/claude",
            })
        );
        assert_eq!(clean(APP_MUTED, json!([1])), None);
        let settings = json!({ "keybindings": { "usage.tokens": "cmd-t" }, "locale": "ko" });
        assert_eq!(clean(APP_SETTINGS, settings.clone()).unwrap(), settings);
    }

    #[test]
    fn accounts_signed_in_here_stay_signed_in() {
        let out = |id: &str| json!({ "id": id, "home": { "kind": "signedOut" } });
        let signed_in = |id: &str| json!({ "id": id, "home": { "kind": "default" } });
        let file = json!({ "accounts": [out("a"), out("b")], "defaultHome": "/Users/bo/c" });
        let here = json!({ "accounts": [signed_in("n"), signed_in("b")], "homeInUse": "/x" });
        assert_eq!(
            join_accounts(file.clone(), &here, true),
            json!({
                "accounts": [out("a"), signed_in("b"), signed_in("n")],
                "defaultHome": "/Users/bo/c",
            })
        );
        assert_eq!(
            join_accounts(file.clone(), &here, false).get("defaultHome"),
            None
        );
        assert_eq!(join_accounts(file.clone(), &Value::Null, false), file);
    }
}
