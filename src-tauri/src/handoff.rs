// Frugale handoff blocks join sessions into chats; no model call is involved.
// The parsing itself lives beside the index that stores it: handoff_block, next_block,
// context_tokens, pick_origin and the handoff.check.js tests are in index.rs.

use crate::chat::Chats;
use serde_json::{json, Value};
use std::fs;
use std::path::Path;
use std::sync::Mutex;
use std::time::{SystemTime, UNIX_EPOCH};
use tauri::{AppHandle, Emitter, Manager};

// main.js:396-402: every live end_turn comes as an entry without a prompt; a handoff block adds one with it.
pub fn offer_handoffs(app: &AppHandle, handoffs: Vec<Value>) {
    let chats = app.state::<Chats>();
    for handoff in handoffs {
        let Some(id) = handoff["id"].as_str() else { continue };
        if !chats.is_live(id) {
            crate::debug_log!("handoff", "{id}: transcript event skipped, chat not open here (handoff block: {}, compacted: {})", handoff["prompt"].is_string(), handoff["compacted"] == true);
            continue;
        }
        match handoff["prompt"].as_str().filter(|prompt| !prompt.is_empty()) {
            Some(prompt) => {
                crate::debug_log!("handoff", "{id}: handoff block, {} chars, context {} tokens", prompt.len(), handoff["tokens"]);
                let _ = app.emit("chat:handoff", [json!(id), json!({ "prompt": prompt, "tokens": handoff["tokens"].clone() })]);
            }
            None => {
                let event = if handoff["compacted"] == true { "chat:compacted" } else { "chat:turn-end" };
                let _ = app.emit(event, [json!(id)]);
            }
        }
    }
}

// Most task ids one notice lists; the count itself is never cut.
const MAX_TASKS: usize = 50;

// One chat's wait state from `<data>/handoff/<session>.json`: {"v":1,"session","due":true,"waiting":N,"tasks":[ids],"updated"}.
// Anything that is not due, has no session or waits for nothing reads as not waiting.
fn parse_waiting(stem: &str, text: &str) -> Option<Value> {
    let file: Value = serde_json::from_str(text.trim_start_matches('\u{feff}')).ok()?;
    if file["due"] != true {
        return None;
    }
    let session = file["session"].as_str().filter(|session| !session.is_empty()).unwrap_or(stem);
    let tasks: Vec<&str> = file["tasks"].as_array().map(|tasks| tasks.iter().filter_map(Value::as_str).filter(|id| !id.is_empty()).collect()).unwrap_or_default();
    let waiting = file["waiting"].as_u64().unwrap_or(tasks.len() as u64).max(tasks.len() as u64);
    if waiting == 0 {
        return None;
    }
    Some(json!({ "session": session, "waiting": waiting, "tasks": tasks.into_iter().take(MAX_TASKS).collect::<Vec<_>>(), "updated": file["updated"].clone() }))
}

// Every chat that has a handoff due while its delegates still run. The plugin deletes a file when the notice goes out or nothing is pending, so no file means not waiting.
fn read_waiting(dir: &Path) -> Vec<Value> {
    let Ok(entries) = fs::read_dir(dir) else { return Vec::new() };
    let mut waiting: Vec<Value> = entries.flatten().filter_map(|entry| {
        let path = entry.path();
        if path.extension().and_then(|ext| ext.to_str()) != Some("json") {
            return None;
        }
        let stem = path.file_stem()?.to_str()?;
        parse_waiting(stem, &fs::read_to_string(&path).ok()?)
    }).collect();
    waiting.sort_by(|a, b| a["session"].as_str().cmp(&b["session"].as_str()));
    waiting
}

// A pending file not touched for this long belongs to a cut job, not a running one; the plugin uses the same limit.
const CUT_S: f64 = 90.0;

// The plugin rewrites the wait file only on the chat's next prompt or tool call, so the running tasks come from `<data>/pending`.
fn keep_running(waiting: Vec<Value>, pending: &Path, now_s: f64) -> Vec<Value> {
    if waiting.is_empty() {
        return waiting;
    }
    let mut running: Vec<(String, String)> = fs::read_dir(pending).into_iter().flatten().flatten().filter_map(|entry| {
        let path = entry.path();
        if path.extension().and_then(|ext| ext.to_str()) != Some("json") {
            return None;
        }
        let job: Value = serde_json::from_str(&fs::read_to_string(&path).ok()?).ok()?;
        (now_s - job["updated"].as_f64()? <= CUT_S).then_some((job["session"].as_str()?.to_owned(), path.file_stem()?.to_str()?.to_owned()))
    }).collect();
    running.sort();
    waiting.into_iter().filter_map(|mut entry| {
        let tasks: Vec<&str> = running.iter().filter(|(session, _)| entry["session"] == session.as_str()).map(|(_, id)| id.as_str()).collect();
        if tasks.is_empty() {
            return None;
        }
        entry["waiting"] = json!(tasks.len());
        entry["tasks"] = json!(tasks.into_iter().take(MAX_TASKS).collect::<Vec<_>>());
        Some(entry)
    }).collect()
}

// The Deck polls this while chats are open: one entry per chat whose handoff waits for running tasks.
#[tauri::command]
pub async fn handoff_waiting(app: AppHandle) -> Vec<Value> {
    tauri::async_runtime::spawn_blocking(move || {
        let home = app.state::<Mutex<crate::accounts::Accounts>>().lock().unwrap().home.clone();
        let data = crate::compat::data_dir(&home);
        let now = SystemTime::now().duration_since(UNIX_EPOCH).unwrap_or_default().as_secs_f64();
        keep_running(read_waiting(&data.join("handoff")), &data.join("pending"), now)
    }).await.unwrap_or_default()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reads_a_due_file_with_its_pending_tasks() {
        let text = r#"{"v":1,"session":"abc","due":true,"waiting":3,"tasks":["j1","j2","j3"],"updated":1700000000}"#;
        let waiting = parse_waiting("abc", text).unwrap();
        assert_eq!(waiting["session"], "abc");
        assert_eq!(waiting["waiting"], 3);
        assert_eq!(waiting["tasks"], json!(["j1", "j2", "j3"]));
        assert_eq!(waiting["updated"], 1700000000);
    }

    #[test]
    fn counts_from_the_task_list_when_the_number_is_missing_or_short() {
        assert_eq!(parse_waiting("s", r#"{"due":true,"tasks":["a","b"]}"#).unwrap()["waiting"], 2);
        assert_eq!(parse_waiting("s", r#"{"due":true,"waiting":1,"tasks":["a","b"]}"#).unwrap()["waiting"], 2);
        assert_eq!(parse_waiting("s", r#"{"due":true,"waiting":4}"#).unwrap()["tasks"], json!([]));
    }

    #[test]
    fn the_file_name_names_the_chat_when_the_file_does_not() {
        assert_eq!(parse_waiting("from-name", r#"{"due":true,"waiting":1}"#).unwrap()["session"], "from-name");
        assert_eq!(parse_waiting("from-name", "\u{feff}{\"due\":true,\"session\":\"inside\",\"waiting\":1}").unwrap()["session"], "inside");
    }

    #[test]
    fn a_file_that_is_not_due_or_waits_for_nothing_is_not_waiting() {
        assert!(parse_waiting("s", r#"{"due":false,"waiting":2,"tasks":["a"]}"#).is_none());
        assert!(parse_waiting("s", r#"{"waiting":2}"#).is_none());
        assert!(parse_waiting("s", r#"{"due":true,"waiting":0,"tasks":[]}"#).is_none());
        assert!(parse_waiting("s", "not json").is_none());
        assert!(parse_waiting("s", "").is_none());
    }

    #[test]
    fn caps_the_listed_tasks_but_not_the_count() {
        let ids: Vec<String> = (0..80).map(|n| format!("\"j{n}\"")).collect();
        let waiting = parse_waiting("s", &format!(r#"{{"due":true,"waiting":80,"tasks":[{}]}}"#, ids.join(","))).unwrap();
        assert_eq!(waiting["waiting"], 80);
        assert_eq!(waiting["tasks"].as_array().unwrap().len(), MAX_TASKS);
    }

    #[test]
    fn a_finished_or_cut_task_no_longer_holds_the_chat() {
        let stamp = SystemTime::now().duration_since(UNIX_EPOCH).unwrap().as_nanos();
        let dir = std::env::temp_dir().join(format!("deck-pending-{}-{stamp}", std::process::id()));
        let wait = |session: &str| json!({ "session": session, "waiting": 1, "tasks": ["ended"], "updated": 0 });
        assert!(keep_running(vec![wait("a")], &dir, 1000.0).is_empty());
        fs::create_dir_all(&dir).unwrap();
        fs::write(dir.join("cut.json"), r#"{"session":"a","updated":800}"#).unwrap();
        fs::write(dir.join("live.json"), r#"{"session":"b","updated":950.5}"#).unwrap();
        fs::write(dir.join("half.json"), "{").unwrap();
        let waiting = keep_running(vec![wait("a"), wait("b")], &dir, 1000.0);
        assert_eq!(waiting, [json!({ "session": "b", "waiting": 1, "tasks": ["live"], "updated": 0 })]);
        fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn reads_the_folder_and_skips_other_files() {
        let stamp = SystemTime::now().duration_since(UNIX_EPOCH).unwrap().as_nanos();
        let dir = std::env::temp_dir().join(format!("deck-handoff-{}-{stamp}", std::process::id()));
        assert!(read_waiting(&dir).is_empty());
        fs::create_dir_all(&dir).unwrap();
        fs::write(dir.join("b.json"), r#"{"v":1,"session":"b","due":true,"waiting":1,"tasks":["j9"]}"#).unwrap();
        fs::write(dir.join("a.json"), r#"{"v":1,"session":"a","due":true,"waiting":2,"tasks":["j1","j2"]}"#).unwrap();
        fs::write(dir.join("c.json"), r#"{"v":1,"session":"c","due":false}"#).unwrap();
        fs::write(dir.join("broken.json"), "{").unwrap();
        fs::write(dir.join("notes.txt"), r#"{"due":true,"waiting":1}"#).unwrap();
        let waiting = read_waiting(&dir);
        assert_eq!(waiting.iter().map(|entry| entry["session"].as_str().unwrap()).collect::<Vec<_>>(), ["a", "b"]);
        fs::remove_file(dir.join("a.json")).unwrap();
        assert_eq!(read_waiting(&dir).len(), 1);
        fs::remove_dir_all(&dir).unwrap();
    }
}
