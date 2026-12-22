// What the move dialog shows, built from a dry run or from a finished move.
use serde_json::{json, Value};
use std::collections::BTreeSet;

fn list<'a>(value: &'a Value, key: &str) -> &'a [Value] {
    value[key].as_array().map_or(&[], Vec::as_slice)
}

fn text<'a>(value: &'a Value, key: &str) -> &'a str {
    value[key].as_str().unwrap_or_default()
}

// One row per app, in the order the plan lists them.
fn rewrites(result: &Value) -> Vec<Value> {
    let mut rows: Vec<Value> = Vec::new();
    for update in list(result, "updates") {
        let app = text(update, "app");
        let index = rows
            .iter()
            .position(|row| text(row, "app") == app)
            .unwrap_or_else(|| {
                let transcripts = match app {
                    "Claude transcripts" => result["transcripts"].clone(),
                    _ => Value::Null,
                };
                rows.push(json!({
                    "app": app, "how": update["how"], "files": [], "needsClick": false,
                    "note": "", "transcripts": transcripts,
                }));
                rows.len() - 1
            });
        let row = &mut rows[index];
        if let Some(files) = row["files"].as_array_mut() {
            files.extend_from_slice(list(update, "files"));
        }
        if update["needs_click"] == true {
            row["needsClick"] = json!(true);
        }
        if text(row, "note").is_empty() {
            row["note"] = json!(text(update, "note"));
        }
    }
    rows
}

fn chats(result: &Value) -> Vec<Value> {
    let mut rows: Vec<Value> = list(result, "open_chats")
        .iter()
        .map(|session| json!({ "session": session, "busy": false, "account": null }))
        .collect();
    for chat in list(result, "busy_chats") {
        let busy = json!({ "session": chat["session"], "busy": true, "account": chat["account"] });
        match rows
            .iter_mut()
            .find(|row| row["session"] == chat["session"])
        {
            Some(row) => *row = busy,
            None => rows.push(busy),
        }
    }
    rows
}

// An app whose update needs a click (GitHub Desktop) is shown once, from its update. Other manual items stay,
// even for an app with updates: a database it still holds open is skipped and listed here.
fn notes(result: &Value) -> Vec<Value> {
    let clicks: BTreeSet<&str> = list(result, "updates")
        .iter()
        .filter(|update| update["needs_click"] == true)
        .map(|update| text(update, "app"))
        .collect();
    list(result, "manual")
        .iter()
        .filter(|note| !clicks.contains(text(note, "app")))
        .map(|note| json!({ "app": note["app"], "why": text(note, "why"), "steps": text(note, "steps") }))
        .collect()
}

pub(crate) fn review(result: &Value) -> Value {
    let blockers: Vec<Value> = list(result, "blockers")
        .iter()
        .map(|blocker| {
            let mut row = json!({
                "app": blocker["app"], "pid": blocker["pid"], "exe": text(blocker, "exe"),
                "restartable": blocker["restartable"] != false,
            });
            if blocker["lock"] == true {
                row["lock"] = json!(true);
            }
            row
        })
        .collect();
    let groups = match &result["group_folders"] {
        Value::Null => json!({}),
        groups => groups.clone(),
    };
    let mut view = json!({
        "from": text(result, "from"), "to": text(result, "to"), "backup": text(result, "backup"),
        "destination": result["destination"], "groupFolders": groups, "rewrites": rewrites(result),
        "chats": chats(result), "blockers": blockers, "notes": notes(result),
    });
    if !result["source_files"].is_null() {
        view["sourceFiles"] = result["source_files"].clone();
    }
    view
}

pub(crate) fn outcome(result: &Value) -> Value {
    let items = list(result, "items");
    let failed = items
        .iter()
        .find(|item| item["status"] == "failed")
        .unwrap_or(&Value::Null);
    let error = failed["error"]
        .as_str()
        .unwrap_or_else(|| text(result, "error"));
    let restored: Vec<&Value> = items
        .iter()
        .filter(|item| item["status"] == "restored")
        .collect();
    let skipped: Vec<String> = list(result, "skipped")
        .iter()
        .map(|entry| entry.as_str().map_or_else(|| entry.to_string(), str::to_owned))
        .collect();
    json!({
        "ok": result["ok"] == true, "rolledBack": result["rolled_back"] == true, "app": text(failed, "app"),
        "error": error, "restored": restored, "skipped": skipped, "backup": text(result, "backup"),
        "notes": notes(result),
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn review_of_a_dry_run() {
        let view = review(&json!({
            "from": "C:\\work\\move me", "to": "D:\\moved", "backup": "C:\\backup", "transcripts": 3,
            "open_chats": ["idle", "running"],
            "busy_chats": [{ "session": "running", "account": ".claude-claude-5x", "pid": null, "last_write_s": 18 }],
            "blockers": [{ "app": "Editor", "pid": 71, "exe": "C:\\Editor.exe", "restartable": true }, { "app": "Locked folder", "pid": null }],
            "updates": [
                { "app": "Claude transcripts", "how": "rewrite", "files": ["a.jsonl"], "needs_click": false, "note": "" },
                { "app": "Git", "how": "rewrite", "files": [".gitconfig"], "needs_click": false, "note": "" },
                { "app": "Claude transcripts", "how": "rewrite", "files": ["b.jsonl"], "needs_click": false, "note": "Second." },
                { "app": "GitHub Desktop", "how": "re-add", "files": ["db"], "needs_click": true, "note": "Stays as missing." },
            ],
            "manual": [
                { "app": "GitHub Desktop", "why": "x", "steps": "y" },
                { "app": "Git", "why": "Locked.", "steps": "Close it." },
                { "app": "Rider", "why": "Locked." },
            ],
        }));
        assert_eq!(view["rewrites"], json!([
            { "app": "Claude transcripts", "how": "rewrite", "files": ["a.jsonl", "b.jsonl"], "needsClick": false, "note": "Second.", "transcripts": 3 },
            { "app": "Git", "how": "rewrite", "files": [".gitconfig"], "needsClick": false, "note": "", "transcripts": null },
            { "app": "GitHub Desktop", "how": "re-add", "files": ["db"], "needsClick": true, "note": "Stays as missing.", "transcripts": null },
        ]));
        assert_eq!(view["chats"], json!([
            { "session": "idle", "busy": false, "account": null },
            { "session": "running", "busy": true, "account": ".claude-claude-5x" },
        ]));
        assert_eq!(view["blockers"], json!([
            { "app": "Editor", "pid": 71, "exe": "C:\\Editor.exe", "restartable": true },
            { "app": "Locked folder", "pid": null, "exe": "", "restartable": true },
        ]));
        assert_eq!(view["notes"], json!([
            { "app": "Git", "why": "Locked.", "steps": "Close it." },
            { "app": "Rider", "why": "Locked.", "steps": "" },
        ]));
    }

    #[test]
    fn review_of_an_empty_result() {
        assert_eq!(review(&json!({})), json!({
            "from": "", "to": "", "backup": "", "destination": null, "groupFolders": {},
            "rewrites": [], "chats": [], "blockers": [], "notes": [],
        }));
        let busy = json!({ "busy_chats": [{ "session": "s", "account": "main", "pid": null }] });
        assert_eq!(review(&busy)["chats"], json!([{ "session": "s", "busy": true, "account": "main" }]));
    }

    #[test]
    fn review_marks_the_lock_probe() {
        let view = review(&json!({ "blockers": [
            { "app": "cannot move a: locked", "pid": null, "lock": true },
            { "app": "could not list processes", "pid": null },
        ] }));
        assert_eq!(view["blockers"][0]["lock"], json!(true));
        assert_eq!(view["blockers"][0]["app"], "cannot move a: locked");
        assert!(view["blockers"][1]["lock"].is_null());
    }

    #[test]
    fn outcome_of_a_move() {
        let failed = outcome(&json!({
            "ok": false, "rolled_back": true, "error": "later", "backup": "C:\\backup",
            "items": [
                { "app": "Claude transcripts", "item": "x", "status": "failed", "error": "in use" },
                { "app": "Git", "item": ".gitconfig", "status": "restored" },
            ],
            "skipped": ["D:/moved kept", { "path": "x" }],
            "manual": [{ "app": "Rider", "why": "Locked.", "steps": "Reopen it." }],
        }));
        assert_eq!(failed, json!({
            "ok": false, "rolledBack": true, "app": "Claude transcripts", "error": "in use",
            "restored": [{ "app": "Git", "item": ".gitconfig", "status": "restored" }],
            "skipped": ["D:/moved kept", "{\"path\":\"x\"}"], "backup": "C:\\backup",
            "notes": [{ "app": "Rider", "why": "Locked.", "steps": "Reopen it." }],
        }));
        assert_eq!(outcome(&json!({ "error": "target exists", "blockers": [] }))["error"], "target exists");
        assert_eq!(outcome(&json!({ "ok": true, "items": [] }))["ok"], true);
    }
}
