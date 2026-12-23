#![allow(dead_code)] // The organizer's writes (titles, model joins and workspaces) come with phase 4.

use base64::{engine::general_purpose::STANDARD, Engine};
use rusqlite::{named_params, params, Connection, OptionalExtension, TransactionBehavior};
use serde::Deserialize;
use serde_json::{json, Value};
use std::collections::{HashMap, HashSet, VecDeque};
use std::fs;
use std::hash::{DefaultHasher, Hash, Hasher};
use std::io::{self, BufRead, BufReader, Read, Seek, SeekFrom, Write};
use std::path::{Component, Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::mpsc::{self, RecvTimeoutError};
use std::sync::{Arc, Mutex};
use std::thread;
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};
use notify::{RecursiveMode, Watcher};
use tauri::{AppHandle, Emitter, Manager, State};
use crate::chat::Chats;
use crate::handoff;
use crate::archive;

type Result<T> = std::result::Result<T, Box<dyn std::error::Error>>;
const CHUNK: usize = 1 << 20;
const BATCH: usize = 500;

fn text(value: &Value) -> Value {
    value.as_str().map_or(Value::Null, |s| json!(s))
}

pub(crate) fn truthy(value: &Value) -> bool {
    match value {
        Value::Null => false,
        Value::Bool(b) => *b,
        Value::Number(n) => n.as_f64().is_some_and(|n| n != 0.0),
        Value::String(s) => !s.is_empty(),
        _ => true,
    }
}

pub(crate) fn whitespace(c: char) -> bool {
    (c.is_whitespace() && c != '\u{85}') || c == '\u{feff}'
}

pub(crate) fn trim(s: &str) -> &str {
    s.trim_matches(whitespace)
}

fn collapse_ws(s: &str) -> String {
    s.split(whitespace).filter(|s| !s.is_empty()).collect::<Vec<_>>().join(" ")
}

fn first_text(content: &Value) -> &Value {
    if content.is_string() { content } else {
        content.as_array().and_then(|a| a.iter().find(|b| b["type"] == "text"))
            .map_or(&Value::Null, |b| &b["text"])
    }
}

fn line_end(c: char) -> bool {
    matches!(c, '\r' | '\n' | '\u{2028}' | '\u{2029}')
}

fn goal_line(prompt: &str) -> Option<&str> {
    for (start, _) in std::iter::once((0, '\n')).chain(
        prompt.char_indices().filter(|(_, c)| line_end(*c)).map(|(i, c)| (i + c.len_utf8(), c))
    ) {
        if let Some(rest) = prompt[start..].strip_prefix("Goal:") {
            let tail = rest.trim_start_matches(whitespace);
            if let Some(line) = tail.split(line_end).next().filter(|s| !s.is_empty()) { return Some(line); }
            // JS \s* backtracks when the only possible .+ capture is whitespace.
            if let Some((i, _)) = rest.char_indices().rev().find(|(_, c)| !line_end(*c)) {
                return rest[i..].split(line_end).next();
            }
        }
    }
    None
}

pub(crate) fn find_between<'a>(s: &'a str, open: &str, close: &str) -> Option<&'a str> {
    let rest = &s[s.find(open)? + open.len()..];
    Some(&rest[..rest.find(close)?])
}

fn strip_tags(mut s: &str) -> String {
    let mut out = String::new();
    while let Some(start) = s.find('<') {
        out.push_str(&s[..start]);
        s = &s[start..];
        if let Some(end) = s[1..].find('>').map(|i| i + 1).filter(|&i| i > 1) {
            out.push(' ');
            s = &s[end + 1..];
        } else {
            out.push('<');
            s = &s[1..];
        }
    }
    out + s
}

fn prompt_title(content: &Value) -> Option<String> {
    let prompt = first_text(content).as_str()?;
    let command = prompt.match_indices("<command-name>").find_map(|(i, _)| {
        find_between(&prompt[i..], "<command-name>", "</command-name>").filter(|s| !s.contains(line_end))
    });
    let args = find_between(prompt, "<command-args>", "</command-args>").unwrap_or("");
    let title = if let Some(goal) = goal_line(prompt) { goal.to_owned() }
        else if let Some(command) = command.filter(|s| !s.is_empty()) { format!("{command} {args}") }
        else { strip_tags(prompt) };
    let title = collapse_ws(&title);
    if title.is_empty() { None } else {
        // Rust strings replace the lone surrogate if JS's 120-unit slice splits a pair.
        Some(String::from_utf16_lossy(&title.encode_utf16().take(120).collect::<Vec<_>>()))
    }
}

#[derive(Debug, PartialEq)]
struct HandoffBlock { hash: String, goal: String }

fn starts(line: &str, prefix: &str) -> bool {
    line.trim_start_matches(whitespace).starts_with(prefix)
}

// "Done:" or a note before the colon, as in "Done (uncommitted):".
fn label(line: &str, name: &str) -> bool {
    line.trim_start_matches(whitespace).strip_prefix(name).map(|rest| rest.trim_start_matches(whitespace))
        .is_some_and(|rest| rest.starts_with(':') || (rest.starts_with('(') && rest.contains("):")))
}

fn handoff_block(body: &Value) -> Option<HandoffBlock> {
    let body = body.as_str()?;
    let cut = ["</pasted_content", "</command-args"].iter().filter_map(|s| body.find(s)).min().unwrap_or(body.len());
    let lines: Vec<_> = body[..cut].split('\n').collect();
    let from = lines.iter().position(|s| starts(s, "Goal:"))?;
    let taken = &lines[from..];
    let taken = &taken[..taken.iter().skip(1).position(|s| starts(s, "```")).map_or(taken.len(), |i| i + 1)];
    if !taken.iter().any(|s| label(s, "Done")) || !taken.iter().any(|s| label(s, "Pending")) { return None; }
    let kept: Vec<_> = taken.iter().filter(|s| !starts(s, "Usage:")).map(|s| collapse_ws(s)).filter(|s| !s.is_empty()).collect();
    Some(HandoffBlock { hash: sha1_hex(kept.join("\n").as_bytes()), goal: trim(&kept[0][5..]).to_owned() })
}

fn next_block(body: &Value) -> Option<String> {
    let lines: Vec<_> = body.as_str()?.split('\n').collect();
    let from = lines.iter().rposition(|s| crate::compat::strip_command(s.trim_start_matches(whitespace)).is_some())?;
    let taken = &lines[from..];
    let taken = &taken[..taken.iter().position(|s| starts(s, "```")).unwrap_or(taken.len())];
    if !taken.iter().any(|s| starts(s, "Goal:")) || !taken.iter().any(|s| starts(s, "Next step:")) { return None; }
    Some(trim(&taken.iter().filter(|s| !starts(s, "Usage:")).map(|s| s.trim_end_matches(whitespace)).collect::<Vec<_>>().join("\n")).to_owned())
}

#[derive(Debug, PartialEq)]
struct PickOrigin { parent: Option<String>, candidates: Vec<String> }

fn pick_origin(id: &str, hash: &Value, goal: &Value, at: &str, emissions: &[Value]) -> PickOrigin {
    let earlier: Vec<_> = emissions.iter().filter(|r| r["session_id"] != id && r["at"].as_str().is_some_and(|t| t < at)).collect();
    let exact: Vec<_> = earlier.iter().copied().filter(|r| &r["hash"] == hash).collect();
    let pool = if exact.is_empty() { earlier.into_iter().filter(|r| &r["goal"] == goal).collect() } else { exact };
    let latest = pool.iter().filter_map(|r| r["at"].as_str()).max();
    let mut top = Vec::new();
    for row in pool.iter().filter(|r| r["at"].as_str() == latest) {
        let id = row["session_id"].as_str().unwrap().to_owned();
        if !top.contains(&id) { top.push(id); }
    }
    if top.len() == 1 { PickOrigin { parent: top.pop(), candidates: vec![] } }
    else { PickOrigin { parent: None, candidates: top } }
}

// Older Frugale handoffs can use dated section labels, and do not carry a session ID.
fn handoff_quote<'a>(body: &'a str, first_prompt: bool) -> Option<String> {
    let body = trim(body);
    let body = body.strip_prefix("<pasted_content>").map(trim).unwrap_or(body);
    // The plugin skill resolves "/frugale" to "frugale:frugale" ("/frugal" to "frugal:frugal" for the old plugin); both are read.
    let strip = |body: &'a str, wrap: &dyn Fn(&str) -> String| crate::compat::MODE_NAMES.iter()
        .find_map(|name| body.strip_prefix(wrap(name).as_str())).map(trim).unwrap_or(body);
    let body = strip(body, &|name| format!("<command-message>{name}</command-message>"));
    let body = strip(body, &|name| format!("<command-name>/{name}</command-name>"));
    let body = body.strip_prefix("<command-args>").map(trim).unwrap_or(body);
    let body = body.strip_prefix('/').and_then(|body| crate::compat::MODE_NAMES.iter().find_map(|name| body.strip_prefix(name).filter(|rest| rest.starts_with(line_end))))
        .map(trim).unwrap_or(body);
    if first_prompt && !body.starts_with("Goal:") { return None; }
    let end = ["</pasted_content", "</command-args"].iter().filter_map(|tag| body.find(tag)).min().unwrap_or(body.len());
    let mut lines = body[..end].lines().skip_while(|line| !starts(line, "Goal:"));
    let goal = lines.next()?;
    if trim(goal.trim_start().strip_prefix("Goal:")?).is_empty() { return None; }
    let mut fields = 0;
    let mut quote = vec![collapse_ws(goal)];
    for line in lines {
        if starts(line, "```") || starts(line, "Usage:") || starts(line, "User note:") { break; }
        if fields < 2 && starts(line, ["Done", "Pending"][fields])
            && line.trim_start().strip_prefix(["Done", "Pending"][fields]).is_some_and(|rest| {
                rest.starts_with(':') || (rest.starts_with([' ', '(']) && rest.contains(':'))
            })
        { fields += 1; }
        else if fields == 2 && starts(line, "Next step:") { fields += 1; }
        let line = collapse_ws(line);
        if !line.is_empty() { quote.push(line); }
    }
    (fields == 3).then(|| format!("quote:{}", sha1_hex(quote.join("\n").as_bytes())))
}

fn context_tokens(usage: &Value) -> Value {
    let sum = ["input_tokens", "cache_creation_input_tokens", "cache_read_input_tokens"].iter()
        .filter_map(|k| usage[k].as_f64()).filter(|n| n.is_finite()).fold(0.0, |sum, n| sum + n);
    if sum.fract() == 0.0 && sum >= i64::MIN as f64 && sum < i64::MAX as f64 { json!(sum as i64) } else { json!(sum) }
}

fn sha1_hex(data: &[u8]) -> String {
    let mut h = [0x67452301u32, 0xefcdab89, 0x98badcfe, 0x10325476, 0xc3d2e1f0];
    let mut msg = data.to_vec();
    msg.push(0x80);
    while msg.len() % 64 != 56 { msg.push(0); }
    msg.extend_from_slice(&(data.len() as u64 * 8).to_be_bytes());
    for chunk in msg.as_chunks::<64>().0 {
        let mut w = [0u32; 80];
        for (word, bytes) in w.iter_mut().zip(chunk.as_chunks::<4>().0) {
            *word = u32::from_be_bytes(*bytes);
        }
        for i in 16..80 { w[i] = (w[i - 3] ^ w[i - 8] ^ w[i - 14] ^ w[i - 16]).rotate_left(1); }
        let [mut a, mut b, mut c, mut d, mut e] = h;
        for (i, word) in w.iter().enumerate() {
            let (f, k) = match i {
                0..20 => ((b & c) | ((!b) & d), 0x5a827999),
                20..40 => (b ^ c ^ d, 0x6ed9eba1),
                40..60 => ((b & c) | (b & d) | (c & d), 0x8f1bbcdc),
                _ => (b ^ c ^ d, 0xca62c1d6),
            };
            let next = a.rotate_left(5).wrapping_add(f).wrapping_add(e).wrapping_add(k).wrapping_add(*word);
            (a, b, c, d, e) = (next, a, b.rotate_left(30), c, d);
        }
        for (value, add) in h.iter_mut().zip([a, b, c, d, e]) { *value = value.wrapping_add(add); }
    }
    h.iter().map(|n| format!("{n:08x}")).collect()
}

fn all(db: &Connection, sql: &str, params: impl rusqlite::Params) -> rusqlite::Result<Vec<Value>> {
    let mut stmt = db.prepare_cached(sql)?;
    let names: Vec<_> = stmt.column_names().into_iter().map(str::to_owned).collect();
    let rows = stmt.query_map(params, |row| {
        let mut object = serde_json::Map::new();
        for (i, name) in names.iter().enumerate() {
            let value = match row.get_ref(i)? {
                rusqlite::types::ValueRef::Null => Value::Null,
                rusqlite::types::ValueRef::Integer(n) => json!(n),
                rusqlite::types::ValueRef::Real(n) => json!(n),
                _ => json!(row.get::<_, String>(i)?),
            };
            object.insert(name.clone(), value);
        }
        Ok(Value::Object(object))
    })?;
    rows.collect()
}

pub fn open_index(file: &str) -> Result<Connection> {
    if let Some(parent) = Path::new(file).parent().filter(|p| !p.as_os_str().is_empty()) { fs::create_dir_all(parent)?; }
    let mut db = Connection::open(file)?;
    // Another connection may hold deck.db: rusqlite already waits 5 s for its lock; WAL lets readers run beside a writer.
    // Transactions take the write lock at BEGIN: a deferred one that reads and then writes fails at once with SQLITE_BUSY_SNAPSHOT
    // when another connection committed in between, without waiting.
    db.set_transaction_behavior(TransactionBehavior::Immediate);
    db.query_row("PRAGMA journal_mode = WAL", [], |r| r.get::<_, String>(0))?;
    if db.query_row("PRAGMA user_version", [], |r| r.get::<_, i64>(0))? >= 10 { return Ok(db); }
    let schema = db.transaction_with_behavior(TransactionBehavior::Immediate)?;
    let version = schema.query_row("PRAGMA user_version", [], |r| r.get::<_, i64>(0))?;
    if version >= 10 {
        schema.commit()?;
        return Ok(db);
    }
    // Version 3 added session_text, so every transcript is read again to fill it.
    if version < 3 { schema.execute_batch("DROP TABLE IF EXISTS sessions; DROP TABLE IF EXISTS session_text; DROP TABLE IF EXISTS session_handoffs")?; }
    schema.execute_batch(r#"CREATE TABLE IF NOT EXISTS sessions (
    id TEXT PRIMARY KEY,
    file TEXT NOT NULL,
    size INTEGER NOT NULL,
    offset INTEGER NOT NULL,
    cwd TEXT,
    entrypoint TEXT,
    custom_title TEXT,
    ai_title TEXT,
    first_prompt TEXT,
    turns INTEGER NOT NULL,
    last_at TEXT,
    started_at TEXT,
    handoff_hash TEXT,
    handoff_goal TEXT,
    mtime INTEGER,
    handoff_quote TEXT,
    summary TEXT,
    code_title TEXT
  )"#)?;
    // Version 4 keeps cached rows visible and rereads transcripts without a fingerprint to import quoted handoffs.
    if version == 3 { schema.execute_batch("ALTER TABLE sessions ADD COLUMN mtime INTEGER; ALTER TABLE sessions ADD COLUMN handoff_quote TEXT")?; }
    schema.execute_batch("CREATE TABLE IF NOT EXISTS deck_sessions (id TEXT PRIMARY KEY)")?;
    schema.execute_batch(r#"CREATE TABLE IF NOT EXISTS session_org (
    session_id TEXT PRIMARY KEY,
    pinned INTEGER NOT NULL,
    space TEXT,
    tags TEXT NOT NULL
  )"#)?;
    schema.execute_batch(r#"CREATE TABLE IF NOT EXISTS session_auto (
    session_id TEXT PRIMARY KEY,
    topic TEXT,
    title TEXT
  )"#)?;
    schema.execute_batch(r#"CREATE TABLE IF NOT EXISTS session_handoffs (
    session_id TEXT NOT NULL,
    hash TEXT NOT NULL,
    goal TEXT NOT NULL,
    at TEXT NOT NULL,
    PRIMARY KEY (session_id, hash)
  )"#)?;
    schema.execute_batch(r#"CREATE INDEX IF NOT EXISTS session_handoffs_hash ON session_handoffs (hash)"#)?;
    schema.execute_batch(r#"CREATE INDEX IF NOT EXISTS session_handoffs_goal ON session_handoffs (goal)"#)?;
    schema.execute_batch(r#"CREATE TABLE IF NOT EXISTS session_links (session_id TEXT PRIMARY KEY, parent_id TEXT, origin TEXT NOT NULL)"#)?;
    schema.execute_batch(r#"CREATE TABLE IF NOT EXISTS session_group (session_id TEXT PRIMARY KEY, name TEXT NOT NULL)"#)?;
    schema.execute_batch(r#"CREATE TABLE IF NOT EXISTS group_workspace (name TEXT PRIMARY KEY COLLATE NOCASE, workspace TEXT NOT NULL, origin TEXT NOT NULL)"#)?;
    schema.execute_batch(r#"CREATE TABLE IF NOT EXISTS workspace_parent (name TEXT PRIMARY KEY COLLATE NOCASE, parent TEXT NOT NULL)"#)?;
    schema.execute_batch(r#"CREATE TABLE IF NOT EXISTS sidebar_icon (
        kind TEXT NOT NULL CHECK(kind IN ('workspace', 'group')),
        name TEXT NOT NULL COLLATE NOCASE,
        icon TEXT NOT NULL,
        PRIMARY KEY(kind, name)
    )"#)?;
    schema.execute_batch(r#"CREATE TABLE IF NOT EXISTS session_archived (session_id TEXT PRIMARY KEY, at TEXT NOT NULL)"#)?;
    // Message search: a session's prompts and replies, one row per message. Folds case and accents.
    schema.execute_batch(r#"CREATE VIRTUAL TABLE IF NOT EXISTS session_text USING fts5(session_id UNINDEXED, body, tokenize = 'unicode61 remove_diacritics 2')"#)?;
    // Version 5 rereads unlinked chats started with the namespaced "/frugal:frugal" command.
    if version == 4 {
        schema.execute_batch("UPDATE sessions SET mtime = NULL WHERE handoff_quote IS NULL AND first_prompt LIKE '%frugal:frugal%'")?;
    }
    // Version 7 adds what rules read: a session's summary line, the title its first real prompt gives, and the tools and files it used.
    // Existing sessions keep showing while their transcripts are read again; the person's own tables stay.
    for column in ["summary", "code_title"] {
        let has: i64 = schema.query_row("SELECT COUNT(*) FROM pragma_table_info('sessions') WHERE name = ?", [column], |r| r.get(0))?;
        if has == 0 { schema.execute_batch(&format!("ALTER TABLE sessions ADD COLUMN {column} TEXT"))?; }
    }
    schema.execute_batch(r#"CREATE TABLE IF NOT EXISTS session_tools (session_id TEXT NOT NULL, tool TEXT NOT NULL, path TEXT NOT NULL, PRIMARY KEY (session_id, tool, path)) WITHOUT ROWID"#)?;
    schema.execute_batch(r#"CREATE INDEX IF NOT EXISTS session_tools_tool ON session_tools (tool)"#)?;
    // The words of the message index, for the search that forgives typos and part-words.
    schema.execute_batch(r#"CREATE VIRTUAL TABLE IF NOT EXISTS session_vocab USING fts5vocab(session_text, 'row')"#)?;
    if version >= 3 && version < 7 { schema.execute_batch("UPDATE sessions SET mtime = NULL")?; }
    schema.execute_batch("CREATE TABLE IF NOT EXISTS folder_moves (old TEXT PRIMARY KEY, new TEXT NOT NULL, at TEXT NOT NULL);
        CREATE TABLE IF NOT EXISTS folder_moves_offset (id INTEGER PRIMARY KEY CHECK(id = 1), offset INTEGER NOT NULL);
        CREATE TABLE IF NOT EXISTS group_parent (name TEXT PRIMARY KEY COLLATE NOCASE, parent TEXT NOT NULL);
        CREATE TABLE IF NOT EXISTS project_meta (
            kind TEXT NOT NULL CHECK(kind IN ('workspace','group','chat')),
            name TEXT NOT NULL COLLATE NOCASE,
            description TEXT NOT NULL DEFAULT '',
            folder TEXT,
            position INTEGER,
            PRIMARY KEY(kind, name)
        );
        CREATE TABLE IF NOT EXISTS session_title (session_id TEXT PRIMARY KEY, title TEXT NOT NULL);
        PRAGMA user_version = 10")?;
    schema.commit()?;
    Ok(db)
}

pub fn mark_deck_sessions(ids: &[String]) -> Result<()> {
    let home = PathBuf::from(std::env::var_os("USERPROFILE").ok_or_else(|| crate::i18n::t("error.no-user-folder", &[]))?);
    let db = open_index(&home.join(".frugale").join("deck").join("deck.db").to_string_lossy())?;
    save_deck_sessions(&db, ids)
}

fn save_deck_sessions(db: &Connection, ids: &[String]) -> Result<()> {
    let tx = db.unchecked_transaction()?;
    {
        let mut save = tx.prepare("INSERT OR IGNORE INTO deck_sessions (id) VALUES (?1)")?;
        for id in ids { save.execute([id])?; }
    }
    tx.commit()?;
    Ok(())
}

fn read_lines(mut file: impl Read, start: u64, mut on_line: impl FnMut(&str)) -> std::io::Result<u64> {
    let mut chunk = vec![0; CHUNK];
    let mut pending = Vec::new();
    let mut offset = start;
    loop {
        let n = file.read(&mut chunk)?;
        if n == 0 { break; }
        pending.extend_from_slice(&chunk[..n]);
        let mut from = 0;
        while let Some(end) = pending[from..].iter().position(|&b| b == b'\n').map(|i| i + from) {
            on_line(&String::from_utf8_lossy(&pending[from..end]));
            from = end + 1;
        }
        offset += from as u64;
        pending.drain(..from);
    }
    Ok(offset)
}

fn session_id(file: &str) -> String {
    let name = Path::new(file).file_name().unwrap_or_default().to_string_lossy();
    let name = name.strip_suffix(".gz").unwrap_or(&name);
    name.strip_suffix(".jsonl").unwrap_or(name).to_owned()
}

// What message search reads: the person's prompts and Claude's replies, without tool calls, their results or meta lines.
fn message_text(record: &Value) -> Option<String> {
    let kind = record["type"].as_str()?;
    if !(kind == "user" || kind == "assistant") || truthy(&record["isSidechain"]) || truthy(&record["isMeta"]) || truthy(&record["toolUseResult"]) { return None; }
    let content = &record["message"]["content"];
    let text = match content.as_str() {
        Some(text) => text.to_owned(),
        None => content.as_array()?.iter().filter(|b| b["type"] == "text").filter_map(|b| b["text"].as_str()).collect::<Vec<_>>().join("
"),
    };
    (!text.trim().is_empty()).then_some(text)
}

// What the tool and file filters read: each tool Claude called, with the file it named (empty when it named none).
fn tool_uses(record: &Value) -> Vec<(String, String)> {
    if record["type"] != "assistant" || truthy(&record["isSidechain"]) { return Vec::new(); }
    record["message"]["content"].as_array().into_iter().flatten().filter(|b| b["type"] == "tool_use").filter_map(|b| {
        let name = b["name"].as_str().filter(|name| !name.is_empty())?;
        let path = ["file_path", "notebook_path", "path"].iter().find_map(|key| b["input"][*key].as_str()).unwrap_or("");
        Some((name.chars().take(100).collect(), path.chars().take(500).collect()))
    }).collect()
}

fn apply_record(row: &mut Value, record: &Value, emissions: &mut Vec<Value>, handoffs: &mut Option<&mut Vec<Value>>) {
    if truthy(&record["isSidechain"]) { return; }
    let kind = record["type"].as_str().unwrap_or("");
    if kind == "custom-title" { row["custom_title"] = text(&record["customTitle"]); }
    if kind == "ai-title" { row["ai_title"] = text(&record["aiTitle"]); }
    if kind == "summary" { if let Some(summary) = record["summary"].as_str().and_then(crate::suggest::summary_title) { row["summary"] = json!(summary); } }
    if kind == "system" && record["subtype"] == "compact_boundary" {
        if let Some(events) = handoffs {
            events.push(json!({"id": row["id"], "compacted": true}));
        }
    }
    if kind == "relocated" && record["relocatedCwd"].is_string() { row["cwd"] = record["relocatedCwd"].clone(); }
    if row["cwd"].is_null() { row["cwd"] = text(&record["cwd"]); }
    if row["entrypoint"].is_null() { row["entrypoint"] = text(&record["entrypoint"]); }
    let content = &record["message"]["content"];
    if kind == "user" && !truthy(&record["isMeta"]) && !truthy(&record["toolUseResult"]) {
        row["turns"] = json!(row["turns"].as_i64().unwrap() + 1);
        if row["first_prompt"].is_null() {
            row["first_prompt"] = json!(prompt_title(content));
            let block = handoff_block(first_text(content));
            row["handoff_hash"] = json!(block.as_ref().map(|b| &b.hash));
            row["handoff_goal"] = json!(block.as_ref().map(|b| &b.goal));
            row["handoff_quote"] = json!(first_text(content).as_str().and_then(|body| handoff_quote(body, true)));
        }
        if row["code_title"].is_null() { row["code_title"] = json!(first_text(content).as_str().and_then(crate::suggest::real_prompt)); }
    }
    if kind == "user" || kind == "assistant" {
        if record["timestamp"].is_string() { row["last_at"] = record["timestamp"].clone(); }
        if row["started_at"].is_null() { row["started_at"] = text(&record["timestamp"]); }
    }
    if kind == "assistant" {
        let blocks: Vec<_> = if content.is_string() { vec![content] } else {
            content.as_array().into_iter().flatten().filter(|b| b["type"] == "text").map(|b| &b["text"]).collect()
        };
        for body in &blocks {
            let Some(at) = record["timestamp"].as_str() else { continue };
            if let Some(block) = handoff_block(body) {
                emissions.push(json!({"hash": block.hash, "goal": block.goal, "at": at}));
            }
            if let Some(quote) = body.as_str().filter(|body| body.contains("Next step:")).and_then(|body| handoff_quote(body, false)) {
                emissions.push(json!({"hash": quote, "goal": quote, "at": at}));
            }
        }
        if let Some(handoffs) = handoffs {
            if record["message"]["stop_reason"] == "end_turn" {
                handoffs.push(json!({"id": row["id"], "prompt": null}));
                for body in blocks {
                    if let Some(prompt) = next_block(body) {
                        handoffs.push(json!({"id": row["id"], "prompt": prompt, "tokens": context_tokens(&record["message"]["usage"])}));
                    }
                }
            }
        }
    }
}

fn modified(metadata: &fs::Metadata) -> std::io::Result<i64> {
    let time = metadata.modified()?;
    let nanos = match time.duration_since(UNIX_EPOCH) {
        Ok(elapsed) => elapsed.as_nanos() as i128,
        Err(before) => -(before.duration().as_nanos() as i128),
    };
    Ok(i64::try_from(nanos).map_err(std::io::Error::other)?)
}

// Accounts share transcripts through junctions and hard links, so one file can have several paths.
pub(crate) fn same_transcript(a: &str, b: &str) -> bool {
    a == b || matches!((file_id(a), file_id(b)), (Ok(a), Ok(b)) if a == b)
}

#[cfg(windows)]
fn file_id(file: &str) -> std::io::Result<(u64, u64)> {
    use std::os::windows::io::AsRawHandle;
    use windows::Win32::{Foundation::HANDLE, Storage::FileSystem::{GetFileInformationByHandle, BY_HANDLE_FILE_INFORMATION}};
    let file = fs::File::open(file)?;
    let mut info = BY_HANDLE_FILE_INFORMATION::default();
    // SAFETY: the handle stays open for the call and `info` is a valid out pointer.
    unsafe { GetFileInformationByHandle(HANDLE(file.as_raw_handle()), &mut info) }.map_err(std::io::Error::other)?;
    Ok((info.dwVolumeSerialNumber.into(), u64::from(info.nFileIndexHigh) << 32 | u64::from(info.nFileIndexLow)))
}

#[cfg(not(windows))]
fn file_id(file: &str) -> std::io::Result<(u64, u64)> {
    use std::os::unix::fs::MetadataExt;
    let metadata = fs::metadata(file)?;
    Ok((metadata.dev(), metadata.ino()))
}

pub fn sync_file(db: &Connection, file: &str, handoffs: Option<&mut Vec<Value>>) -> Result<bool> {
    let metadata = fs::metadata(file)?;
    sync_transcript(db, file, metadata.len(), modified(&metadata)?, handoffs, None)
}

fn sync_transcript(db: &Connection, file: &str, size: u64, mtime: i64, mut handoffs: Option<&mut Vec<Value>>, text_rows: Option<&[i64]>) -> Result<bool> {
    let id = session_id(file);
    let mut row = all(db, "SELECT * FROM sessions WHERE id = ?", [&id])?.pop().unwrap_or(Value::Null);
    let had_row = !row.is_null();
    let stored = row["file"].as_str().map(str::to_owned);
    let same_file = stored.as_deref().is_some_and(|stored| same_transcript(stored, file));
    // The stored path stays while it names this file, so it does not flip between links.
    let path = stored.filter(|_| same_file).unwrap_or_else(|| file.to_owned());
    let old_size = row["size"].as_u64().unwrap_or_default();
    if same_file && old_size == size && row["mtime"].as_i64() == Some(mtime) { return Ok(false); }
    // An archive copy is gzipped. A restored live file shares its decoded bytes and offset.
    let copy = archive::is_copy(file);
    let restored = !copy && !same_file && row["file"].as_str().is_some_and(archive::is_copy);
    let needs_import = row["mtime"].is_null();
    let rebuild = needs_import || copy || (same_file && size <= old_size)
        || (!same_file && !restored) || size < row["offset"].as_u64().unwrap_or_default();
    if rebuild {
        // Replaying an existing transcript must not offer yesterday's handoffs again.
        if had_row { handoffs = None; }
        row = json!({"id": id, "file": file, "offset": 0, "cwd": null, "entrypoint": null, "custom_title": null,
            "ai_title": null, "first_prompt": null, "turns": 0, "last_at": null, "started_at": null,
            "handoff_hash": null, "handoff_goal": null, "handoff_quote": null, "summary": null, "code_title": null});
    }
    row["file"] = json!(path);
    row["size"] = json!(size);
    let mut emissions = Vec::new();
    let mut texts = Vec::new();
    let mut tools: HashSet<(String, String)> = HashSet::new();
    let start = row["offset"].as_u64().unwrap();
    let mut reader = fs::File::open(file)?;
    let on_line = |line: &str| {
        if let Ok(record) = serde_json::from_str::<Value>(line) {
            if record.is_object() || record.is_array() { apply_record(&mut row, &record, &mut emissions, &mut handoffs); }
            if let Some(text) = message_text(&record) { texts.push(text); }
            tools.extend(tool_uses(&record));
        }
    };
    let offset = if copy { read_lines(flate2::read::GzDecoder::new(reader), 0, on_line)? } else {
        reader.seek(SeekFrom::Start(start))?;
        read_lines(reader, start, on_line)?
    };
    row["offset"] = json!(offset);
    if let Some(cwd) = row["cwd"].as_str() {
        if let Some(effective) = FolderMoves::load(db)?.resolve(Path::new(cwd)) { row["cwd"] = json!(effective); }
    }
    db.execute_batch("SAVEPOINT sync_transcript")?;
    let saved = (|| -> rusqlite::Result<()> {
        // A rebuild reads the whole transcript again, so the tools it used are replaced, never added to.
        if rebuild { db.execute("DELETE FROM session_tools WHERE session_id = ?", [&id])?; }
        if rebuild && had_row {
            db.execute("DELETE FROM session_handoffs WHERE session_id = ?", [&id])?;
            remove_session_text(db, &id, text_rows)?;
        }
        db.prepare_cached(r#"INSERT OR REPLACE INTO sessions (id, file, size, offset, cwd, entrypoint, custom_title, ai_title, first_prompt, turns, last_at, started_at, handoff_hash, handoff_goal, mtime, handoff_quote, summary, code_title)
    VALUES (:id, :file, :size, :offset, :cwd, :entrypoint, :custom_title, :ai_title, :first_prompt, :turns, :last_at, :started_at, :handoff_hash, :handoff_goal, :mtime, :handoff_quote, :summary, :code_title)"#)?.execute(named_params! {
            ":id": row["id"].as_str(), ":file": row["file"].as_str(), ":size": row["size"].as_i64(), ":offset": row["offset"].as_i64(),
            ":cwd": row["cwd"].as_str(), ":entrypoint": row["entrypoint"].as_str(), ":custom_title": row["custom_title"].as_str(),
            ":ai_title": row["ai_title"].as_str(), ":first_prompt": row["first_prompt"].as_str(), ":turns": row["turns"].as_i64(),
            ":last_at": row["last_at"].as_str(), ":started_at": row["started_at"].as_str(), ":handoff_hash": row["handoff_hash"].as_str(),
            ":handoff_goal": row["handoff_goal"].as_str(), ":mtime": mtime, ":handoff_quote": row["handoff_quote"].as_str(),
            ":summary": row["summary"].as_str(), ":code_title": row["code_title"].as_str()
        })?;
        let mut save = db.prepare_cached("INSERT OR IGNORE INTO session_handoffs (session_id, hash, goal, at) VALUES (?, ?, ?, ?)")?;
        for e in emissions { save.execute(params![id, e["hash"].as_str(), e["goal"].as_str(), e["at"].as_str()])?; }
        let mut add = db.prepare_cached("INSERT INTO session_text (session_id, body) VALUES (?, ?)")?;
        for text in texts { add.execute(params![id, text])?; }
        let mut used = db.prepare_cached("INSERT OR IGNORE INTO session_tools (session_id, tool, path) VALUES (?, ?, ?)")?;
        for (tool, path) in tools { used.execute(params![id, tool, path])?; }
        Ok(())
    })();
    if saved.is_err() { db.execute_batch("ROLLBACK TO sync_transcript; RELEASE sync_transcript")?; }
    saved?;
    db.execute_batch("RELEASE sync_transcript")?;
    Ok(true)
}

fn remove_session_text(db: &Connection, id: &str, text_rows: Option<&[i64]>) -> rusqlite::Result<()> {
    if let Some(rows) = text_rows {
        let mut delete = db.prepare_cached("DELETE FROM session_text WHERE rowid = ? AND session_id = ?")?;
        for rowid in rows { delete.execute(params![rowid, id])?; }
    } else {
        db.execute("DELETE FROM session_text WHERE session_id = ?", [id])?;
    }
    Ok(())
}

fn remove_session(db: &Connection, file: &str, text_rows: Option<&[i64]>) -> Result<()> {
    let id = session_id(file);
    db.execute("DELETE FROM session_handoffs WHERE session_id = ?", [&id])?;
    db.execute("DELETE FROM session_tools WHERE session_id = ?", [&id])?;
    remove_session_text(db, &id, text_rows)?;
    db.execute("DELETE FROM sessions WHERE id = ?", [&id])?;
    Ok(())
}

pub fn scan(db: &Connection, roots: &[String], on_batch: impl FnMut(usize, usize)) -> Result<bool> {
    scan_serving(db, roots, on_batch, None)
}

struct ScanRoots {
    unique: Vec<PathBuf>,
    aliases: HashMap<String, PathBuf>,
}

fn scan_key(path: &Path) -> String {
    let path = path.to_string_lossy();
    if cfg!(windows) { path.replace('/', "\\").to_lowercase() } else { path.into_owned() }
}

impl ScanRoots {
    fn new(roots: impl IntoIterator<Item = PathBuf>) -> Self {
        let mut real = HashSet::new();
        let mut unique = Vec::new();
        let mut aliases = HashMap::new();
        for root in roots {
            let target = fs::canonicalize(&root).unwrap_or_else(|_| root.clone());
            if real.insert(scan_key(&target)) { unique.push(root.clone()); }
            aliases.insert(scan_key(&root), target);
        }
        Self { unique, aliases }
    }

    fn file_key(&self, file: &str) -> String {
        let path = Path::new(file);
        if let Some((project, root)) = path.parent().and_then(|p| Some((p.file_name()?, p.parent()?))) {
            if let Some(real) = self.aliases.get(&scan_key(root)) {
                return scan_key(&real.join(project).join(path.file_name().unwrap()));
            }
        }
        scan_key(path)
    }
}

const SERVE_EVERY: Duration = Duration::from_millis(200);
// SQLite's lock is not fair: without a gap the scan takes it again before another connection's busy handler retries.
const YIELD: Duration = Duration::from_millis(30);

// `between` runs with no transaction open, so other writes to the index do not wait for the whole scan.
fn scan_serving(db: &Connection, roots: &[String], on_batch: impl FnMut(usize, usize), between: Option<&mut dyn FnMut()>) -> Result<bool> {
    scan_roots(db, &ScanRoots::new(roots.iter().map(PathBuf::from)), on_batch, between)
}

fn scan_roots(db: &Connection, roots: &ScanRoots, mut on_batch: impl FnMut(usize, usize), mut between: Option<&mut dyn FnMut()>) -> Result<bool> {
    let mut known = db.prepare("SELECT id, file, size, mtime FROM sessions")?;
    let known: HashMap<String, (String, i64, Option<i64>)> = known.query_map([], |row| {
        Ok((row.get(0)?, (row.get(1)?, row.get(2)?, row.get(3)?)))
    })?.collect::<rusqlite::Result<_>>()?;
    let known_paths: HashMap<&str, String> = known.iter().map(|(id, (path, _, _))| (id.as_str(), roots.file_key(path))).collect();
    let mut seen = HashMap::new();
    let mut files: Vec<(String, String, fs::DirEntry)> = Vec::new();
    if let Some(serve) = between.as_mut() { serve(); }
    let mut served = Instant::now();
    for root in roots.unique.iter().filter(|root| root.exists()) {
        for project in fs::read_dir(root)? {
            let project = project?;
            if !project.file_type()?.is_dir() { continue; }
            for entry in fs::read_dir(project.path())? {
                let entry = entry?;
                if let Some(serve) = between.as_mut().filter(|_| served.elapsed() >= SERVE_EVERY) {
                    serve();
                    served = Instant::now();
                }
                let file = entry.path().to_string_lossy().into_owned();
                if !entry.file_type()?.is_file() || !(file.ends_with(".jsonl") || archive::is_copy(&file)) { continue; }
                let id = session_id(&file);
                if let Some(&i) = seen.get(&id) {
                    let (previous, _, _): &(String, _, _) = &files[i];
                    // After a merge conflict, keep the indexed transcript if both files still exist.
                    if archive::is_copy(previous) == archive::is_copy(&file) && known_paths.get(id.as_str()).is_some_and(|path| *path == roots.file_key(&file)) {
                        files[i] = (file, id, entry);
                    }
                } else {
                    seen.insert(id.clone(), files.len());
                    files.push((file, id, entry));
                }
            }
        }
    }
    let total = files.len();
    let mut candidates = Vec::new();
    for (file, id, entry) in files {
        if let Some(serve) = between.as_mut().filter(|_| served.elapsed() >= SERVE_EVERY) {
            serve();
            served = Instant::now();
        }
        if let Ok((size, mtime)) = entry.metadata().and_then(|metadata| Ok((metadata.len(), modified(&metadata)?))) {
            let same = known.get(&id).is_some_and(|(_, old_size, old_mtime)| {
                *old_mtime == Some(mtime) && u64::try_from(*old_size).ok() == Some(size) && known_paths[id.as_str()] == roots.file_key(&file)
            });
            if !same { candidates.push((file, id, size, mtime)); }
        }
    }
    candidates.sort_unstable_by_key(|(_, _, _, mtime)| std::cmp::Reverse(*mtime));
    // FTS does not index its session_id column: deleting by it reads the whole table (0.1 s a session on a 225 MB deck.db).
    // A migration, a removal or an indexed transcript read again from its start reads the row IDs once and deletes by rowid.
    let again = |(file, id, size, _): &(String, String, u64, i64)| known.get(id).is_some_and(|(_, old_size, _)| {
        u64::try_from(*old_size).is_ok_and(|old| *size <= old) || known_paths[id.as_str()] != roots.file_key(file)
    });
    let text_rows = if known.iter().any(|(id, (_, _, mtime))| mtime.is_none() || !seen.contains_key(id)) || candidates.iter().any(again) {
        let mut rows = HashMap::<String, Vec<i64>>::new();
        let mut after = i64::MIN;
        loop {
            let mut more = false;
            // The statement is closed before serving, and the next one resumes after the last row read.
            {
                let mut query = db.prepare_cached("SELECT session_id, rowid FROM session_text WHERE rowid > ? ORDER BY rowid")?;
                let mut found = query.query([after])?;
                while let Some(row) = found.next()? {
                    after = row.get(1)?;
                    rows.entry(row.get(0)?).or_default().push(after);
                    if between.is_some() && served.elapsed() >= SERVE_EVERY {
                        more = true;
                        break;
                    }
                }
            }
            if !more { break; }
            if let Some(serve) = between.as_mut() { serve(); }
            served = Instant::now();
        }
        Some(rows)
    } else { None };
    let text_rows_of = |id: &str| text_rows.as_ref().map(|rows| rows.get(id).map(Vec::as_slice).unwrap_or_default());
    on_batch(0, total);
    let mut done = 0usize;
    let mut changed = false;
    if let Some(serve) = between.as_mut() { serve(); }
    served = Instant::now();
    let mut tx = db.unchecked_transaction()?;
    for (file, id, size, mtime) in candidates {
        // A slow transcript must not start on a budget the files before it already spent.
        if let Some(serve) = between.as_mut().filter(|_| served.elapsed() >= SERVE_EVERY) {
            tx.commit()?;
            serve();
            thread::sleep(YIELD);
            served = Instant::now();
            tx = db.unchecked_transaction()?;
        }
        // The directory entry of a hard link can lag behind the file, so ask the file itself.
        let (size, mtime) = fs::metadata(&file).and_then(|metadata| Ok((metadata.len(), modified(&metadata)?))).unwrap_or((size, mtime));
        match sync_transcript(&tx, &file, size, mtime, None, text_rows_of(&id)) {
            Ok(updated) => changed |= updated,
            Err(error) if is_busy(&*error) => return Err(error),
            Err(error) => crate::debug_log!("index", "Could not index {file}: {error}"),
        }
        done += 1;
        let batch = done.is_multiple_of(BATCH);
        if batch || (between.is_some() && served.elapsed() >= SERVE_EVERY) {
            tx.commit()?;
            if batch { on_batch(done, total); }
            if let Some(serve) = between.as_mut() {
                serve();
                thread::sleep(YIELD);
                served = Instant::now();
            }
            tx = db.unchecked_transaction()?;
        }
    }
    for (id, (file, _, _)) in known {
        if !seen.contains_key(&id) {
            remove_session(&tx, &file, text_rows_of(&id))?;
            changed = true;
            // Each session is removed whole, so a commit here leaves only whole sessions for the next scan.
            if let Some(serve) = between.as_mut().filter(|_| served.elapsed() >= SERVE_EVERY) {
                tx.commit()?;
                serve();
                thread::sleep(YIELD);
                served = Instant::now();
                tx = db.unchecked_transaction()?;
            }
        }
    }
    tx.commit()?;
    // Unchanged files still count toward progress even though they need no writes.
    for batch in (done / BATCH + 1)..=(total / BATCH) { on_batch(batch * BATCH, total); }
    on_batch(total, total);
    Ok(changed)
}

// Sessions whose messages hold every word, each word anywhere in the session and matched as a prefix.
// frugal: words under 2 characters are left out; add a prefix index (fts5 prefix='2 3') if short prefixes get slow.
fn fts_word(word: &str) -> Option<String> {
    (word.chars().filter(|c| c.is_alphanumeric()).count() >= 2).then(|| format!("\"{}\"*", word.replace('"', "\"\"")))
}

fn fts_terms(query: &str) -> impl Iterator<Item = String> + '_ {
    query.split_whitespace().filter_map(fts_word).take(8)
}

pub fn search_text(db: &Connection, query: &str) -> Result<Vec<String>> {
    let mut found: Option<HashSet<String>> = None;
    for term in fts_terms(query) {
        let ids: HashSet<String> = db.prepare_cached("SELECT DISTINCT session_id FROM session_text WHERE session_text MATCH ?")?
            .query_map([term], |r| r.get(0))?.collect::<rusqlite::Result<_>>()?;
        let ids = match found { Some(before) => before.intersection(&ids).cloned().collect(), None => ids };
        if ids.is_empty() { return Ok(Vec::new()); }
        found = Some(ids);
    }
    Ok(found.into_iter().flatten().collect())
}

const FIND_LIMIT: usize = 100;
const FIND_ROWS: i64 = 3000;
// Below this many results, the search also tries words like the typed ones.
const FIND_ENOUGH: usize = 5;

// The messages that match, best first by bm25, each with the words around the match.
fn ranked_messages(db: &Connection, expression: &str) -> Result<Vec<(String, f64, String)>> {
    let mut query = db.prepare_cached("SELECT session_id, bm25(session_text), snippet(session_text, 1, '', '', '…', 16) FROM session_text WHERE session_text MATCH ?1 ORDER BY rank LIMIT ?2")?;
    let rows = query.query_map(params![expression, FIND_ROWS], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)))?.collect::<rusqlite::Result<_>>()?;
    Ok(rows)
}

// Sessions whose messages hold every expression (each in any message), best first; a lower score is a better match.
fn ranked_sessions(db: &Connection, expressions: &[String]) -> Result<Vec<(String, f64, String)>> {
    let mut found: Option<Vec<(String, f64, String)>> = None;
    for expression in expressions {
        let mut seen = HashSet::new();
        let rows: Vec<_> = ranked_messages(db, expression)?.into_iter().filter(|(id, _, _)| seen.insert(id.clone())).collect();
        found = Some(match found {
            None => rows,
            Some(before) => {
                let scores: HashMap<&str, f64> = rows.iter().map(|(id, score, _)| (id.as_str(), *score)).collect();
                before.into_iter().filter_map(|(id, score, snippet)| scores.get(id.as_str()).map(|next| (id, score + next, snippet))).collect()
            }
        });
        if found.as_ref().is_some_and(Vec::is_empty) { break; }
    }
    let mut found = found.unwrap_or_default();
    found.sort_by(|a, b| a.1.total_cmp(&b.1));
    Ok(found)
}

// The words of the index that hold `word` or are about its length, for the typo search.
fn vocabulary(db: &Connection, word: &str) -> Vec<String> {
    let length = word.chars().count() as i64;
    let like = format!("%{}%", word.replace('!', "!!").replace('%', "!%").replace('_', "!_"));
    let found = (|| -> rusqlite::Result<Vec<String>> {
        db.prepare_cached("SELECT term FROM session_vocab WHERE term LIKE ?1 ESCAPE '!' OR length(term) BETWEEN ?2 AND ?3 LIMIT 300000")?
            .query_map(params![like, length - 3, length + 3], |r| r.get(0))?.collect()
    })();
    found.unwrap_or_default()
}

// Sessions that used every tool or touched every file named, or None when no such filter was typed.
fn used(db: &Connection, column: &str, values: &[String]) -> Result<Option<HashSet<String>>> {
    let mut found: Option<HashSet<String>> = None;
    for value in values {
        let like = format!("%{}%", value.to_lowercase().replace('\\', "/").replace('!', "!!").replace('%', "!%").replace('_', "!_"));
        let sql = format!("SELECT DISTINCT session_id FROM session_tools WHERE replace(lower({column}), '\\', '/') LIKE ?1 ESCAPE '!'");
        let ids: HashSet<String> = db.prepare_cached(&sql)?.query_map([like], |r| r.get(0))?.collect::<rusqlite::Result<_>>()?;
        found = Some(match found { Some(before) => before.intersection(&ids).cloned().collect(), None => ids });
    }
    Ok(found)
}

// The projects folder's parent: the Claude config folder a transcript was written under. Archive copies carry no account.
fn config_dir(file: &str) -> Option<String> {
    if archive::is_copy(file) { return None; }
    let mut up = Path::new(file).ancestors();
    let projects = up.nth(2)?;
    if projects.file_name()? != "projects" { return None; }
    Some(up.next()?.to_string_lossy().replace('\\', "/").to_lowercase())
}

// What the search box finds: filters typed as folder:, account:, file:, tool:, before: and after:, then the words. Chats whose
// title or folder holds every word come first, newest first; then those whose messages do, best match first (bm25) with the
// words around the match. With few results, words like the typed ones (typos, part-words) are tried too.
// `sessions` are the listed chats and `accounts` the Claude accounts (id, name, configDir), read only for account:.
pub fn find_text(db: &Connection, sessions: &[Value], query: &str, accounts: &[Value]) -> Result<Vec<Value>> {
    let q = crate::suggest::parse_query(query);
    if q.words.is_empty() && !q.has_filters() { return Ok(Vec::new()); }
    let (files, tools) = (used(db, "path", &q.file)?, used(db, "tool", &q.tool)?);
    let dirs: Vec<Vec<String>> = q.account.iter().map(|wanted| {
        let wanted = wanted.to_lowercase();
        accounts.iter().filter(|a| a["id"].as_str().is_some_and(|id| id.to_lowercase().contains(&wanted)) || a["name"].as_str().is_some_and(|name| name.to_lowercase().contains(&wanted)))
            .filter_map(|a| a["configDir"].as_str()).map(|dir| dir.replace('\\', "/").to_lowercase()).collect()
    }).collect();
    let folders: Vec<String> = q.folder.iter().map(|folder| folder.replace('\\', "/").to_lowercase()).collect();
    let allowed: Vec<&Value> = sessions.iter().filter(|s| {
        let id = s["id"].as_str().unwrap_or("");
        let day = s["lastAt"].as_str().map_or("", |at| at.get(..10).unwrap_or(at));
        let cwd = s["cwd"].as_str().unwrap_or("").replace('\\', "/").to_lowercase();
        let account = s["file"].as_str().and_then(config_dir);
        folders.iter().all(|folder| cwd.contains(folder.as_str()))
            && dirs.iter().all(|dirs| account.as_ref().is_some_and(|account| dirs.contains(account)))
            && q.after.as_deref().is_none_or(|after| day >= after) && q.before.as_deref().is_none_or(|before| day < before)
            && files.as_ref().is_none_or(|ids| ids.contains(id)) && tools.as_ref().is_none_or(|ids| ids.contains(id))
    }).collect();
    let mut found: Vec<Value> = Vec::new();
    if q.words.is_empty() {
        found.extend(allowed.iter().take(FIND_LIMIT).map(|s| json!({"id": s["id"], "snippet": null})));
        return Ok(found);
    }
    let ids: HashSet<&str> = allowed.iter().filter_map(|s| s["id"].as_str()).collect();
    let expressions: Vec<String> = q.words.iter().filter_map(|word| fts_word(word)).take(8).collect();
    let mut hits = if expressions.is_empty() { Vec::new() } else { ranked_sessions(db, &expressions)? };
    hits.retain(|(id, _, _)| ids.contains(id.as_str()));
    let snippet = |hit: Option<&(String, f64, String)>| hit.map_or(Value::Null, |(_, _, text)| json!(single_line(text, 160)));
    let words: Vec<String> = q.words.iter().map(|word| word.to_lowercase()).collect();
    let mut seen: HashSet<String> = HashSet::new();
    for s in &allowed {
        let tags = s["tags"].as_array().into_iter().flatten().filter_map(Value::as_str).collect::<Vec<_>>().join(" ");
        let text = format!("{} {} {} {}", s["title"].as_str().unwrap_or(""), s["cwd"].as_str().unwrap_or(""), s["space"].as_str().unwrap_or(""), tags).to_lowercase();
        let id = s["id"].as_str().unwrap_or("");
        if words.iter().all(|word| text.contains(word.as_str())) && seen.insert(id.to_owned()) {
            found.push(json!({"id": id, "snippet": snippet(hits.iter().find(|hit| hit.0 == id))}));
        }
    }
    for hit in &hits {
        if seen.insert(hit.0.clone()) { found.push(json!({"id": hit.0, "snippet": snippet(Some(hit))})); }
    }
    if found.len() < FIND_ENOUGH {
        let mut like: Vec<String> = Vec::new();
        for word in &words {
            let near = crate::suggest::similar_terms(word, &vocabulary(db, word), 12);
            match (near.is_empty(), fts_word(word)) {
                (false, _) => like.push(near.iter().map(|term| format!("\"{}\"", term.replace('"', "\"\""))).collect::<Vec<_>>().join(" OR ")),
                (true, Some(exact)) => like.push(exact),
                (true, None) => {}
            }
        }
        if !like.is_empty() {
            for hit in ranked_sessions(db, &like).unwrap_or_default() {
                if ids.contains(hit.0.as_str()) && seen.insert(hit.0.clone()) { found.push(json!({"id": hit.0, "snippet": snippet(Some(&hit))})); }
            }
        }
    }
    found.truncate(FIND_LIMIT);
    Ok(found)
}

fn single_line(text: &str, max: usize) -> String {
    let line = collapse_ws(text);
    if line.chars().count() <= max { line } else { line.chars().take(max).collect::<String>() + "…" }
}

pub fn open_read() -> Result<Connection> {
    let home = PathBuf::from(std::env::var_os("USERPROFILE").ok_or_else(|| crate::i18n::t("error.no-user-folder", &[]))?);
    Ok(Connection::open_with_flags(home.join(".frugale").join("deck").join("deck.db"), rusqlite::OpenFlags::SQLITE_OPEN_READ_ONLY)?)
}

pub(crate) fn launch_paths(index: &Index, cwd: &Path, resume: Option<&str>) -> Result<(PathBuf, Option<PathBuf>)> {
    let home = std::env::var_os("USERPROFILE").map(PathBuf::from).ok_or_else(|| crate::i18n::t("error.no-user-folder", &[]))?;
    let data = home.join(".frugale").join("deck");
    let db = open_read()?;
    let journal = data.join("moves.jsonl");
    if let Some(meta) = present(&journal)? {
        if meta.len() > folder_moves_offset(&db)? {
            // The move can reach the disk before the watcher delivers its event.
            let (reply, ready) = mpsc::channel();
            index.send(Msg::RefreshMoves(reply))?;
            ready.recv()??;
        }
    }
    let tx = rusqlite::Transaction::new_unchecked(&db, TransactionBehavior::Deferred)?;
    let (saved, file) = match resume {
        Some(id) => tx.query_row("SELECT cwd, file FROM sessions WHERE id = ?", [id], |r| {
            Ok((r.get::<_, Option<String>>(0)?, Some(PathBuf::from(r.get::<_, String>(1)?))))
        })?,
        None => (None, None),
    };
    let cwd = saved.as_deref().map(Path::new).unwrap_or(cwd);
    let moves = FolderMoves::load(&tx)?;
    let folder = moves.resolve(cwd).ok_or("Folder move cycle")?;
    if let Some(file) = &file {
        moves.check_transcript_location(&folder, file)?;
    }
    fs::create_dir_all(&folder)?;
    tx.commit()?;
    Ok((folder, file))
}

pub struct ChatLinks {
    pub parents: HashMap<String, String>,
    pub ambiguous: Vec<(String, Vec<String>)>,
}

fn detected_origin(db: &Connection, row: &Value) -> Result<PickOrigin> {
    let id = row["id"].as_str().unwrap();
    let at = row["started_at"].as_str().unwrap();
    if let Some(quote) = row["quote"].as_str() {
        let mut query = db.prepare_cached("SELECT DISTINCT session_id FROM session_handoffs JOIN sessions ON id = session_id WHERE hash = ? AND at < ? AND id <> ?")?;
        let mut candidates: Vec<String> = query.query_map(params![quote, at, id], |r| r.get(0))?.collect::<rusqlite::Result<_>>()?;
        return Ok(if candidates.len() == 1 { PickOrigin { parent: candidates.pop(), candidates } }
            else { PickOrigin { parent: None, candidates } });
    }
    let emissions = all(db, "SELECT session_id, hash, goal, at FROM session_handoffs WHERE hash = ? OR goal = ?", params![row["hash"].as_str(), row["goal"].as_str()])?;
    Ok(pick_origin(id, &row["hash"], &row["goal"], at, &emissions))
}

const ORIGIN_ROWS: &str = "SELECT id, handoff_hash AS hash, handoff_goal AS goal, handoff_quote AS quote, started_at FROM sessions WHERE (handoff_hash IS NOT NULL OR handoff_quote IS NOT NULL) AND started_at IS NOT NULL";

pub fn session_parent(db: &Connection, id: &str) -> Result<Option<String>> {
    let override_link: Option<Option<String>> = db.prepare_cached("SELECT parent_id FROM session_links WHERE session_id = ?")?
        .query_row([id], |r| r.get(0)).optional()?;
    if let Some(parent) = override_link { return Ok(parent); }
    let Some(row) = all(db, &format!("{ORIGIN_ROWS} AND id = ?"), [id])?.pop() else { return Ok(None) };
    Ok(detected_origin(db, &row)?.parent)
}

pub fn chat_links(db: &Connection) -> Result<ChatLinks> {
    let mut parents = HashMap::new();
    let mut ambiguous = Vec::new();
    for row in all(db, ORIGIN_ROWS, [])? {
        let id = row["id"].as_str().unwrap();
        let origin = detected_origin(db, &row)?;
        if let Some(parent) = origin.parent { parents.insert(id.to_owned(), parent); }
        else if !origin.candidates.is_empty() { ambiguous.push((id.to_owned(), origin.candidates)); }
    }
    for row in all(db, "SELECT session_id, parent_id FROM session_links", [])? {
        let id = row["session_id"].as_str().unwrap();
        ambiguous.retain(|(child, _)| child != id);
        if let Some(parent) = row["parent_id"].as_str() { parents.insert(id.to_owned(), parent.to_owned()); }
        else { parents.remove(id); }
    }
    Ok(ChatLinks { parents, ambiguous })
}

fn normalized_folder(path: &Path) -> PathBuf {
    let mut normalized = PathBuf::new();
    for part in path.components() {
        match part {
            Component::CurDir => {}
            Component::ParentDir => {
                if normalized.file_name().is_some_and(|s| s != "..") { normalized.pop(); }
                else if !normalized.has_root() { normalized.push(".."); }
            }
            _ => normalized.push(part.as_os_str()),
        }
    }
    normalized
}

fn folder_key(path: &Path) -> String {
    let mut key = normalized_folder(path).to_string_lossy().to_lowercase();
    if !key.ends_with(std::path::MAIN_SEPARATOR) { key.push(std::path::MAIN_SEPARATOR); }
    key
}

fn move_key(name: &str) -> String {
    if cfg!(windows) { name.to_lowercase() } else { name.to_owned() }
}

#[derive(Default)]
struct FolderMoves(Vec<(String, PathBuf)>);

impl FolderMoves {
    fn load(db: &Connection) -> Result<Self> {
        let mut query = db.prepare_cached("SELECT old, new FROM folder_moves ORDER BY rowid")?;
        let moves = query.query_map([], |r| {
            let old: String = r.get(0)?;
            Ok((move_key(&normalized_folder(Path::new(&old)).to_string_lossy()), PathBuf::from(r.get::<_, String>(1)?)))
        })?
            .collect::<rusqlite::Result<_>>()?;
        Ok(Self(moves))
    }

    fn get(&self, key: &str) -> Option<&PathBuf> {
        self.0.iter().find(|(old, _)| old == key).map(|(_, target)| target)
    }

    fn remove(&mut self, key: &str) { self.0.retain(|(old, _)| old != key); }

    // A replaced move counts as the newest, like INSERT OR REPLACE gives it a new rowid.
    fn insert(&mut self, key: String, target: PathBuf) {
        self.remove(&key);
        self.0.push((key, target));
    }

    // Moves apply in the order they were recorded: after one matches, only later moves can change the path again.
    // Each step takes the longest matching prefix, and the position only advances, so it cannot loop.
    fn resolve(&self, cwd: &Path) -> Option<PathBuf> {
        let mut path = normalized_folder(cwd);
        let mut start = 0;
        let mut moved = false;
        while let Some((prefix, at)) = path.ancestors().find_map(|prefix| {
            let key = move_key(&prefix.to_string_lossy());
            self.0[start..].iter().position(|(old, _)| *old == key).map(|offset| (prefix, start + offset))
        }) {
            let next = join_folder(&self.0[at].1, path.strip_prefix(prefix).unwrap());
            path = next;
            start = at + 1;
            moved = true;
        }
        Some(if moved { path } else { cwd.to_owned() })
    }

    fn check_transcript_location(&self, cwd: &Path, file: &Path) -> Result<()> {
        let Some((dir, name)) = file.parent().zip(file.file_name()) else { return Ok(()); };
        let old = move_key(&dir.file_name().unwrap_or_default().to_string_lossy());
        let slug = project_slug(cwd);
        if old != move_key(&slug) && self.0.iter().any(|(path, _)| {
            let slug = project_slug(Path::new(path));
            old == slug || old.strip_prefix(&slug).is_some_and(|suffix| suffix.starts_with('-'))
        }) {
            let target = dir.with_file_name(slug).join(name);
            if target.exists() && !same_transcript(&file.to_string_lossy(), &target.to_string_lossy()) {
                return Err(format!("Folder move conflict: {} already exists, keeping {}", target.display(), file.display()).into());
            }
        }
        Ok(())
    }
}

#[derive(serde::Deserialize)]
struct FolderMove {
    from: PathBuf,
    to: PathBuf,
    at: String,
}

impl FolderMove {
    fn validate(mut self) -> Result<Self> {
        for path in [&mut self.from, &mut self.to] {
            if !path.is_absolute() || path.to_string_lossy().contains('\0') { return Err("Folder moves require absolute paths".into()); }
            *path = normalized_folder(path);
        }
        if self.at.is_empty() || self.relative(&self.to).is_some_and(|path| !path.as_os_str().is_empty()) {
            return Err("Invalid folder move".into());
        }
        Ok(self)
    }

    fn relative<'a>(&self, cwd: &'a Path) -> Option<&'a Path> {
        let old = move_key(&self.from.to_string_lossy());
        cwd.ancestors().find(|prefix| move_key(&prefix.to_string_lossy()) == old)
            .and_then(|prefix| cwd.strip_prefix(prefix).ok())
    }
}

pub(crate) fn project_slug(cwd: &Path) -> String {
    cwd.to_string_lossy().chars().map(|c| if c.is_ascii_alphanumeric() { c } else { '-' }).collect()
}

fn join_folder(folder: &Path, relative: &Path) -> PathBuf {
    if relative.as_os_str().is_empty() { folder.to_owned() } else { folder.join(relative) }
}

fn present(path: &Path) -> io::Result<Option<fs::Metadata>> {
    match fs::symlink_metadata(path) {
        Ok(meta) => Ok(Some(meta)),
        Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(None),
        Err(error) => Err(error),
    }
}

#[cfg(windows)]
fn rename_project_entry(source: &Path, target: &Path) -> io::Result<()> {
    use std::os::windows::ffi::OsStrExt;
    use windows::{core::PCWSTR, Win32::Storage::FileSystem::MoveFileW};
    // Canonicalize the parents for long paths and preserve the name of the entry itself, including links.
    let wide = |path: &Path| -> io::Result<Vec<u16>> {
        Ok(path.parent().unwrap().canonicalize()?.join(path.file_name().unwrap()).as_os_str().encode_wide().chain([0]).collect())
    };
    let (source, target) = (wide(source)?, wide(target)?);
    // SAFETY: both paths are NUL-terminated and live through the call. MoveFileW fails if the destination exists.
    unsafe { MoveFileW(PCWSTR(source.as_ptr()), PCWSTR(target.as_ptr())) }.map_err(io::Error::other)
}

#[cfg(not(windows))]
fn rename_project_entry(source: &Path, target: &Path) -> io::Result<()> {
    if fs::symlink_metadata(source)?.is_dir() { return fs::rename(source, target); }
    fs::hard_link(source, target)?;
    fs::remove_file(source)
}

fn merge_project_dir(source: &Path, target: &Path) -> io::Result<()> {
    let Some(meta) = present(source)? else { return Ok(()); };
    if source == target { return Ok(()); }
    if cfg!(windows) && source.parent() == target.parent() &&
        move_key(&source.to_string_lossy()) == move_key(&target.to_string_lossy()) {
        return fs::rename(source, target);
    }
    let mut destination = present(target)?;
    if destination.is_none() {
        if let Err(error) = rename_project_entry(source, target) {
            destination = present(target)?;
            if destination.is_none() { return Err(error); }
        } else {
            return Ok(());
        }
    }
    if meta.is_dir() && destination.is_some_and(|meta| meta.is_dir()) {
        for entry in fs::read_dir(source)? {
            let entry = entry?;
            merge_project_dir(&entry.path(), &target.join(entry.file_name()))?;
        }
        if fs::read_dir(source)?.next().is_none() { fs::remove_dir(source)?; }
    } else {
        crate::debug_log!("index", "Folder move conflict: {} already exists, keeping {}", target.display(), source.display());
    }
    Ok(())
}

// A slug erases the difference between a path separator and punctuation. Match actual cwd values before moving a subfolder.
fn project_cwd(dir: &Path, slug: &str, moves: &FolderMoves) -> Result<Option<PathBuf>> {
    for entry in fs::read_dir(dir)? {
        let entry = entry?;
        let file = entry.path();
        let name = file.to_string_lossy();
        let copy = archive::is_copy(&name);
        if !entry.file_type()?.is_file() || !(copy || name.ends_with(".jsonl")) { continue; }
        let file = fs::File::open(&file)?;
        let reader: Box<dyn Read> = if copy { Box::new(flate2::read::GzDecoder::new(file)) } else { Box::new(file) };
        let mut reader = BufReader::new(reader);
        let mut line = Vec::new();
        while reader.read_until(b'\n', &mut line)? != 0 {
            let record = serde_json::from_slice::<Value>(&line);
            line.clear();
            let Ok(record) = record else { continue; };
            let Some(cwd) = record["relocatedCwd"].as_str().or_else(|| record["cwd"].as_str()) else { continue; };
            let cwd = Path::new(cwd);
            if move_key(&project_slug(cwd)) == slug { return Ok(Some(cwd.to_owned())); }
            if let Some(cwd) = moves.resolve(cwd).filter(|cwd| move_key(&project_slug(cwd)) == slug) { return Ok(Some(cwd)); }
            break;
        }
    }
    Ok(None)
}

fn moved_slugs(roots: &[PathBuf], movement: &FolderMove, moves: &FolderMoves, sessions: &[Value]) -> Result<HashMap<String, String>> {
    let old = move_key(&project_slug(&movement.from));
    let prefix = format!("{old}-");
    let mut targets = HashMap::from([(old, project_slug(&movement.to))]);
    let mut candidates = HashMap::new();
    for root in roots.iter().filter(|root| root.exists()) {
        for entry in fs::read_dir(root)? {
            let entry = entry?;
            let slug = move_key(&entry.file_name().to_string_lossy());
            if slug.starts_with(&prefix) && entry.file_type()?.is_dir() {
                candidates.entry(slug).or_insert_with(Vec::new).push(entry.path());
            }
        }
    }
    for cwd in sessions.iter().filter_map(|row| row["cwd"].as_str()).map(Path::new) {
        let cwd = normalized_folder(cwd);
        if let Some(relative) = movement.relative(&cwd) {
            targets.insert(move_key(&project_slug(&cwd)), project_slug(&join_folder(&movement.to, relative)));
        }
    }
    let mut unidentified = HashSet::new();
    for (slug, dirs) in candidates {
        if targets.contains_key(&slug) { continue; }
        let mut identified = false;
        for dir in dirs {
            if let Some(cwd) = project_cwd(&dir, &slug, moves)? {
                identified = true;
                if let Some(relative) = movement.relative(&cwd) {
                    targets.insert(slug.clone(), project_slug(&join_folder(&movement.to, relative)));
                }
                break;
            }
        }
        if !identified { unidentified.insert(slug); }
    }
    // A directory with only memory or other metadata may have no transcript carrying its cwd.
    // Follow the moved tree only where its subpaths can account for one of the remaining slugs.
    if !unidentified.is_empty() && movement.to.is_dir() {
        let mut dirs = vec![movement.to.clone()];
        while let Some(dir) = dirs.pop() {
            for entry in fs::read_dir(dir)? {
                let entry = entry?;
                if !entry.file_type()?.is_dir() { continue; }
                let path = entry.path();
                let relative = path.strip_prefix(&movement.to).unwrap();
                let slug = move_key(&project_slug(&movement.from.join(relative)));
                if unidentified.remove(&slug) { targets.insert(slug.clone(), project_slug(&path)); }
                let prefix = format!("{slug}-");
                if unidentified.iter().any(|candidate| candidate.starts_with(&prefix)) { dirs.push(path); }
            }
        }
    }
    Ok(targets)
}

fn apply_folder_move(db: &Connection, roots: &[PathBuf], movement: FolderMove) -> Result<bool> {
    let old = move_key(&movement.from.to_string_lossy());
    let new = move_key(&movement.to.to_string_lossy());
    let mut moves = FolderMoves::load(db)?;
    if movement.from == movement.to || moves.get(&old) == Some(&movement.to) { return Ok(false); }
    let sessions = all(db, "SELECT id, file, cwd FROM sessions", [])?;
    let _archive = archive::COPYING.lock().unwrap_or_else(|poisoned| poisoned.into_inner());
    let targets = moved_slugs(roots, &movement, &moves, &sessions)?;
    // Moving back to a previous location makes that location current again.
    if old != new && moves.resolve(&movement.to).is_some_and(|cwd| move_key(&cwd.to_string_lossy()) == old) {
        db.execute("DELETE FROM folder_moves WHERE old = ?", [&new])?;
        moves.remove(&new);
    }
    moves.insert(old.clone(), movement.to.clone());
    db.execute("INSERT OR REPLACE INTO folder_moves (old, new, at) VALUES (?, ?, ?)", params![old, movement.to.to_str(), movement.at])?;

    for root in roots.iter().filter(|root| root.exists()) {
        let mut sources = Vec::new();
        for entry in fs::read_dir(root)? {
            let entry = entry?;
            // Account links are recreated by share_transcript on resume.
            if entry.file_type()?.is_dir() {
                if let Some(slug) = targets.get(&move_key(&entry.file_name().to_string_lossy())) {
                    sources.push((entry.path(), root.join(slug)));
                }
            }
        }
        sources.sort_by_key(|(source, _)| source.as_os_str().len());
        for (source, target) in sources { merge_project_dir(&source, &target)?; }
    }
    let mut update = db.prepare_cached("UPDATE sessions SET file = ?, cwd = ? WHERE id = ?")?;
    for row in sessions {
        let file = Path::new(row["file"].as_str().unwrap());
        let mut target = file.to_owned();
        if let Some(dir) = file.parent().filter(|dir| dir.parent().is_some_and(|parent| roots.iter().any(|root| root == parent))) {
            if let Some(slug) = dir.file_name().and_then(|name| targets.get(&move_key(&name.to_string_lossy()))) {
                let moved = dir.with_file_name(slug).join(file.file_name().unwrap());
                let same_name = move_key(&file.to_string_lossy()) == move_key(&moved.to_string_lossy());
                if moved.exists() && (!file.exists() || same_name) { target = moved; }
            }
        }
        let cwd = row["cwd"].as_str().map(Path::new);
        let effective = cwd.and_then(|cwd| moves.resolve(cwd)).or_else(|| cwd.map(Path::to_owned));
        if target != file || effective.as_deref() != cwd {
            update.execute(params![target.to_str(), effective.as_deref().and_then(Path::to_str), row["id"].as_str()])?;
        }
    }
    Ok(true)
}

fn folder_moves_offset(db: &Connection) -> Result<u64> {
    let offset = db.query_row("SELECT offset FROM folder_moves_offset WHERE id = 1", [], |r| r.get::<_, i64>(0)).optional()?.unwrap_or(0);
    Ok(u64::try_from(offset)?)
}

fn ingest_folder_moves(db: &Connection, roots: &[PathBuf], journal: &Path) -> Result<bool> {
    let file = match fs::File::open(journal) {
        Ok(file) => file,
        Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(false),
        Err(error) => return Err(error.into()),
    };
    let mut reader = BufReader::new(file);
    let mut line = Vec::new();
    let mut changed = false;
    loop {
        let tx = rusqlite::Transaction::new_unchecked(db, TransactionBehavior::Immediate)?;
        let offset = folder_moves_offset(&tx)?;
        if reader.stream_position()? != offset { reader.seek(SeekFrom::Start(offset))?; }
        line.clear();
        let read = reader.read_until(b'\n', &mut line)?;
        if !line.ends_with(b"\n") { break; }
        match serde_json::from_slice::<FolderMove>(&line).map_err(Into::into).and_then(FolderMove::validate) {
            Ok(movement) => {
                tx.execute_batch("SAVEPOINT folder_move")?;
                match apply_folder_move(&tx, roots, movement) {
                    Ok(applied) => {
                        tx.execute_batch("RELEASE folder_move")?;
                        changed |= applied;
                    }
                    Err(error) => {
                        tx.execute_batch("ROLLBACK TO folder_move; RELEASE folder_move")?;
                        // Busy or locked retries later; anything else would fail the same way forever.
                        if is_busy(&*error) { return Err(error); }
                        crate::debug_log!("index", "Skipped folder move at byte {offset}: {error}");
                    }
                }
            }
            Err(error) => crate::debug_log!("index", "Invalid folder move at byte {offset}: {error}"),
        }
        tx.execute("INSERT OR REPLACE INTO folder_moves_offset (id, offset) VALUES (1, ?)", [i64::try_from(offset + read as u64)?])?;
        tx.commit()?;
    }
    Ok(changed)
}

// A stuck external journal must not make every Deck move fail.
fn ingest_pending_moves(db: &Connection, roots: &[PathBuf], journal: &Path) -> bool {
    ingest_folder_moves(db, roots, journal).unwrap_or_else(|error| {
        crate::debug_log!("index", "Folder move journal not ingested: {error}");
        false
    })
}

fn save_moved_folders(
    db: &Connection, indexing: bool, roots: &[PathBuf], from: PathBuf, to: PathBuf,
    owners: &[crate::projects_move::OwnerMove], undoing: bool,
) -> Result<(Value, bool)> {
    let mut recorded = false;
    let next = update_project_layout(db, indexing, |db| {
        for owner in owners {
            let folder = if undoing { &owner.previous } else { &owner.folder };
            if !undoing && (folder.is_none() || folder == &owner.previous) { continue; }
            let name = trim(&owner.name);
            if name.is_empty() || !matches!(owner.kind.as_str(), "workspace" | "group")
                || owner.id != format!("{}:{}", owner.kind, name.to_lowercase())
                || !project_exists(db, &owner.kind, name)? {
                continue;
            }
            let (description, position) = db.query_row(
                "SELECT description, position FROM project_meta WHERE kind = ? AND name = ?",
                params![owner.kind, name], |row| Ok((row.get::<_, String>(0)?, row.get::<_, Option<i64>>(1)?)),
            ).optional()?.unwrap_or_default();
            save_project_meta(db, &owner.kind, name, &description, folder.as_deref(), position)?;
        }
        let at = db.query_row("SELECT strftime('%Y-%m-%dT%H:%M:%fZ', 'now')", [], |row| row.get(0))?;
        recorded = apply_folder_move(db, roots, FolderMove { from, to, at }.validate()?)?;
        Ok(())
    })?;
    Ok((next, recorded))
}

pub fn list_index(db: &Connection) -> Result<Value> {
    list_index_for(db, None)
}

fn linked_sessions<'a>(links: &'a ChatLinks, ids: &'a HashSet<String>) -> HashSet<&'a str> {
    let mut edges: HashMap<&str, Vec<&str>> = HashMap::new();
    let parents = links.parents.iter();
    let candidates = links.ambiguous.iter().flat_map(|(id, candidates)| candidates.iter().map(move |parent| (id, parent)));
    for (id, parent) in parents.chain(candidates) {
        edges.entry(id).or_default().push(parent);
        edges.entry(parent).or_default().push(id);
    }
    let mut found = HashSet::new();
    let mut stack: Vec<_> = ids.iter().map(String::as_str).collect();
    while let Some(id) = stack.pop() {
        if found.insert(id) { stack.extend(edges.get(id).into_iter().flatten().copied()); }
    }
    found
}

fn list_index_for(db: &Connection, ids: Option<&HashSet<String>>) -> Result<Value> {
    let links = chat_links(db)?;
    let selection = ids.map(|ids| serde_json::to_string(&linked_sessions(&links, ids))).transpose()?;
    let filter = if selection.is_some() { "AND sessions.id IN (SELECT value FROM json_each(?))" } else { "" };
    let moves = FolderMoves::load(db)?;
    let temp = folder_key(&std::env::temp_dir());
    let mut folders = HashMap::new();
    let mut sessions = Vec::new();
    for mut row in all(db, &format!(r#"SELECT id, file, cwd, COALESCE(st.title, NULLIF(custom_title, ''), NULLIF(a.title, ''), NULLIF(ai_title, ''), first_prompt, 'Untitled') AS title, st.title AS deckTitle, last_at AS lastAt, started_at AS startedAt, turns, COALESCE(pinned, 0) AS pinned, space, COALESCE(tags, '[]') AS tags,
      CASE WHEN g.name = '' THEN NULL ELSE COALESCE(g.name, a.topic) END AS topic, NULLIF(g.name, '') AS userGroup, COALESCE(g.name = '', 0) AS noGroup, a.title AS autoTitle, COALESCE(st.title, NULLIF(custom_title, '')) AS customTitle, NULLIF(ai_title, '') AS aiTitle, first_prompt AS firstPrompt, summary, code_title AS codeTitle, ar.at AS archivedAt,
      EXISTS(SELECT 1 FROM deck_sessions d WHERE d.id = sessions.id) AS deck
    FROM sessions LEFT JOIN session_org o ON o.session_id = id LEFT JOIN session_auto a ON a.session_id = id LEFT JOIN session_group g ON g.session_id = id LEFT JOIN session_archived ar ON ar.session_id = id LEFT JOIN session_title st ON st.session_id = id
    WHERE turns > 0 AND cwd IS NOT NULL AND last_at IS NOT NULL AND COALESCE(entrypoint, '') <> 'sdk-cli'
    {filter}
    ORDER BY last_at DESC, sessions.rowid"#), rusqlite::params_from_iter(selection.iter()))? {
        let cwd = row["cwd"].as_str().unwrap();
        let (effective, temporary, missing) = folders.entry(cwd.to_owned()).or_insert_with(|| {
            let effective = moves.resolve(Path::new(cwd)).unwrap_or_else(|| PathBuf::from(cwd));
            let temporary = folder_key(&effective).starts_with(&temp);
            let missing = !effective.exists();
            (effective, temporary, missing)
        });
        if *temporary { continue; }
        row["cwd"] = json!(effective);
        row["missing"] = json!(missing);
        row["pinned"] = json!(row["pinned"] == 1);
        row["deck"] = json!(row["deck"] == 1);
        row["noGroup"] = json!(row["noGroup"] == 1);
        row["archived"] = json!(!row["archivedAt"].is_null());
        row["stored"] = json!(archive::is_copy(row["file"].as_str().unwrap()));
        row["tags"] = serde_json::from_str(row["tags"].as_str().unwrap())?;
        sessions.push(row);
    }
    let listed: HashMap<_, _> = sessions.iter().map(|s| (s["id"].as_str().unwrap().to_owned(), s)).collect();
    let brief = |s: &Value| json!({"id": s["id"], "title": s["title"], "cwd": s["cwd"], "lastAt": s["lastAt"]});
    // Rules settle most of the joins that have several possible origins; ties remain unresolved.
    let settle = |info: &Value, kept: &[String]| -> Option<String> {
        let rows: Vec<&Value> = std::iter::once(info).chain(kept.iter().map(|id| listed[id])).collect();
        let accounts: Vec<Option<String>> = rows.iter().map(|s| s["file"].as_str().and_then(config_dir)).collect();
        let joined: Vec<crate::suggest::Joined> = rows.iter().zip(&accounts).map(|(s, account)| crate::suggest::Joined {
            cwd: s["cwd"].as_str().unwrap_or(""), account: account.as_deref(), started: s["startedAt"].as_str().unwrap_or(""), ended: s["lastAt"].as_str().unwrap_or(""),
        }).collect();
        crate::suggest::pick_join(&joined[0], &joined[1..]).map(|at| kept[at].clone())
    };
    let ChatLinks { mut parents, ambiguous } = links;
    let mut unresolved = Vec::new();
    for (id, candidates) in ambiguous {
        let Some(info) = listed.get(&id) else { continue };
        let kept: Vec<_> = candidates.into_iter().filter(|id| listed.contains_key(id)).collect();
        if kept.len() == 1 { parents.insert(id, kept[0].clone()); }
        else if let Some(parent) = settle(info, &kept).filter(|_| kept.len() > 1) { parents.insert(id, parent); }
        else if !kept.is_empty() {
            let mut entry = brief(info);
            entry["candidates"] = json!(kept.iter().map(|id| brief(listed[id])).collect::<Vec<_>>());
            unresolved.push(entry);
        }
    }
    let listed_ids: HashSet<_> = listed.into_keys().collect();
    for session in &mut sessions {
        let id = session["id"].as_str().unwrap().to_owned();
        session["parentId"] = json!(parents.get(&id).filter(|p| listed_ids.contains(*p)));
        let mut seen = HashSet::from([id.clone()]);
        let mut at = id;
        while let Some(next) = parents.get(&at).filter(|p| listed_ids.contains(*p) && seen.insert((*p).clone())) { at = next.clone(); }
        session["chatId"] = json!(at);
    }
    let workspaces: serde_json::Map<_, _> = all(db, "SELECT name, workspace FROM group_workspace", [])?.into_iter()
        .map(|r| (r["name"].as_str().unwrap().to_owned(), r["workspace"].clone())).collect();
    let workspace_parents: serde_json::Map<_, _> = all(db, "SELECT name, parent FROM workspace_parent", [])?.into_iter()
        .map(|r| (r["name"].as_str().unwrap().to_owned(), r["parent"].clone())).collect();
    let group_parents: serde_json::Map<_, _> = all(db, "SELECT name, parent FROM group_parent", [])?.into_iter()
        .map(|r| (r["name"].as_str().unwrap().to_owned(), r["parent"].clone())).collect();
    let mut project_meta = json!({"workspace": {}, "group": {}, "chat": {}});
    for row in all(db, "SELECT kind, name, description, folder, position FROM project_meta", [])? {
        let (kind, name) = (row["kind"].as_str().unwrap(), row["name"].as_str().unwrap());
        project_meta[kind][name] = if kind == "chat" { json!({"description": row["description"]}) }
            else { json!({"description": row["description"], "folder": row["folder"], "position": row["position"]}) };
    }
    let model_workspaces: i64 = db.query_row("SELECT COUNT(*) AS n FROM group_workspace WHERE origin = 'model'", [], |r| r.get(0))?;
    let model_joins: i64 = db.query_row("SELECT COUNT(*) AS n FROM session_links WHERE origin = 'model'", [], |r| r.get(0))?;
    let mut index = json!({"workspaces": workspaces, "workspaceParents": workspace_parents, "groupParents": group_parents,
        "projectMeta": project_meta, "modelWorkspaces": model_workspaces,
        "ambiguous": unresolved, "modelJoins": model_joins});
    let mut icons = json!({"workspace": {}, "group": {}});
    for row in all(db, "SELECT kind, name, icon FROM sidebar_icon", [])? {
        if let (Some(kind), Some(name), Some(icon)) = (row["kind"].as_str(), row["name"].as_str(), row["icon"].as_str()) {
            icons[kind][name] = serde_json::from_str::<Value>(icon)?;
        }
    }
    index["sidebarIcons"] = icons;
    index["sessions"] = Value::Array(sessions);
    Ok(index)
}

// What list_index shows, plus sessions run in the temp folder.
pub fn archivable(db: &Connection) -> Result<Vec<String>> {
    let mut query = db.prepare("SELECT file FROM sessions WHERE turns > 0 AND cwd IS NOT NULL AND last_at IS NOT NULL AND COALESCE(entrypoint, '') <> 'sdk-cli'")?;
    let files = query.query_map([], |r| r.get(0))?.collect::<rusqlite::Result<_>>()?;
    Ok(files)
}

// Of the files, the ones archivable would list: what the Deck copies as soon as a transcript changes.
pub fn archivable_among(db: &Connection, files: &[String]) -> Result<Vec<String>> {
    let wanted: HashSet<&str> = files.iter().map(String::as_str).collect();
    Ok(archivable(db)?.into_iter().filter(|file| wanted.contains(file.as_str())).collect())
}

// The rows of copies the retention pruned, whose live transcript is gone too.
pub fn forget_copies(db: &Connection, copies: &[String]) -> Result<bool> {
    let mut changed = false;
    for copy in copies {
        if db.query_row("SELECT EXISTS(SELECT 1 FROM sessions WHERE file = ?)", [copy], |r| r.get(0))? {
            remove_session(db, copy, None)?;
            changed = true;
        }
    }
    Ok(changed)
}

pub fn list_sessions(db: &Connection) -> Result<Vec<Value>> {
    Ok(list_index(db)?["sessions"].as_array().unwrap().clone())
}

fn clean_organization(input: &Value) -> Option<Value> {
    let pinned = input["pinned"].as_bool()?;
    let space = trim(input["space"].as_str()?);
    let mut tags: Vec<String> = Vec::new();
    for tag in input["tags"].as_array()? {
        let tag = trim(tag.as_str()?).trim_start_matches('#');
        if tag.is_empty() { continue; }
        if let Some(old) = tags.iter_mut().find(|old| old.to_lowercase() == tag.to_lowercase()) { *old = tag.to_owned(); }
        else { tags.push(tag.to_owned()); }
    }
    Some(json!({"pinned": pinned, "space": if space.is_empty() { None } else { Some(space) }, "tags": tags}))
}

pub fn save_organization(db: &Connection, id: &str, input: &Value) -> Result<bool> {
    let Some(clean) = clean_organization(input) else { return Ok(false) };
    if db.query_row("SELECT 1 FROM sessions WHERE id = ?", [id], |_| Ok(())).optional()?.is_none() { return Ok(false); }
    let known: Option<String> = db.query_row("SELECT space FROM session_org WHERE space = ? COLLATE NOCASE LIMIT 1",
        [clean["space"].as_str()], |r| r.get(0)).optional()?;
    db.execute("INSERT OR REPLACE INTO session_org (session_id, pinned, space, tags) VALUES (?, ?, ?, ?)",
        params![id, clean["pinned"].as_bool(), known.as_deref().or(clean["space"].as_str()), clean["tags"].to_string()])?;
    Ok(true)
}

pub struct LastLink { id: String, previous: Option<Value> }

fn reaches(db: &Connection, id: &str, from: Option<&str>) -> Result<bool> {
    let links = chat_links(db)?;
    let mut seen = HashSet::new();
    let mut at = from;
    while let Some(current) = at {
        if current == id { return Ok(true); }
        if !seen.insert(current) { break; }
        at = links.parents.get(current).map(String::as_str);
    }
    Ok(false)
}

pub fn save_link(db: &Connection, id: &str, parent: Option<&str>, last_link: &mut Option<LastLink>) -> Result<bool> {
    if let Some(parent) = parent {
        if parent == id || db.query_row("SELECT 1 FROM sessions WHERE id = ?", [parent], |_| Ok(())).optional()?.is_none() { return Ok(false); }
    }
    if db.query_row("SELECT 1 FROM sessions WHERE id = ?", [id], |_| Ok(())).optional()?.is_none() || reaches(db, id, parent)? { return Ok(false); }
    let previous = all(db, "SELECT parent_id, origin FROM session_links WHERE session_id = ?", [id])?.pop();
    db.execute("INSERT OR REPLACE INTO session_links (session_id, parent_id, origin) VALUES (?, ?, 'user')", params![id, parent])?;
    *last_link = Some(LastLink { id: id.to_owned(), previous });
    Ok(true)
}

pub fn undo_last_link(db: &Connection, last_link: &mut Option<LastLink>) -> Result<bool> {
    let Some(last) = last_link.as_ref() else { return Ok(false) };
    if let Some(previous) = &last.previous {
        db.execute("INSERT OR REPLACE INTO session_links (session_id, parent_id, origin) VALUES (?, ?, ?)",
            params![last.id, previous["parent_id"].as_str(), previous["origin"].as_str()])?;
    } else { db.execute("DELETE FROM session_links WHERE session_id = ?", [&last.id])?; }
    *last_link = None;
    Ok(true)
}

fn is_uuid(id: &str) -> bool {
    id.len() == 36 && id.bytes().enumerate().all(|(i, c)| if matches!(i, 8 | 13 | 18 | 23) { c == b'-' } else { c.is_ascii_hexdigit() })
}

pub fn save_group(db: &Connection, id: &str, name: Option<&str>) -> Result<bool> {
    let clean = trim(name.unwrap_or(""));
    if !is_uuid(id) || clean.encode_utf16().count() > 500 { return Ok(false); }
    db.execute("INSERT OR REPLACE INTO session_group (session_id, name) VALUES (?, ?)", params![id, clean])?;
    Ok(true)
}

#[derive(Deserialize)]
pub struct ProjectPlacement {
    id: String,
    space: Option<String>,
    // Omitted keeps the override; null explicitly suppresses automatic grouping.
    #[serde(default)]
    group: PlacementGroup,
}

#[derive(Default, Deserialize)]
#[serde(untagged)]
enum PlacementGroup {
    Set(Option<String>),
    #[default]
    #[serde(skip)]
    Keep,
}

fn apply_project_placements(db: &Connection, placements: &[ProjectPlacement]) -> Result<()> {
    let mut space = db.prepare_cached("INSERT INTO session_org (session_id, pinned, space, tags)
        SELECT id, 0, COALESCE((SELECT space FROM session_org WHERE space = ?2 COLLATE NOCASE LIMIT 1), ?2), '[]'
        FROM sessions WHERE id = ?1
        ON CONFLICT(session_id) DO UPDATE SET space = excluded.space")?;
    for placement in placements {
        if trim(&placement.id).is_empty() || (placement.space.is_none() && matches!(placement.group, PlacementGroup::Keep)) {
            return Err(crate::i18n::t("error.invalid-request", &[]).into());
        }
        if let Some(value) = placement.space.as_deref().map(trim) {
            space.execute(params![placement.id, Some(value).filter(|value| !value.is_empty())])?;
        }
        if let PlacementGroup::Set(group) = &placement.group {
            if !save_group(db, &placement.id, group.as_deref())? {
                return Err(crate::i18n::t("error.invalid-request", &[]).into());
            }
        }
    }
    Ok(())
}

fn valid_ids(ids: &Value) -> bool {
    ids.as_array().is_some_and(|a| !a.is_empty() && a.iter().all(|id| id.as_str().is_some_and(is_uuid)))
}

pub fn save_archived(db: &Connection, ids: &Value, archived: bool) -> Result<bool> {
    if !valid_ids(ids) { return Ok(false); }
    let tx = db.unchecked_transaction()?;
    for id in ids.as_array().unwrap() {
        if archived { tx.execute("INSERT OR IGNORE INTO session_archived (session_id, at) VALUES (?, strftime('%Y-%m-%dT%H:%M:%fZ', 'now'))", [id.as_str()])?; }
        else { tx.execute("DELETE FROM session_archived WHERE session_id = ?", [id.as_str()])?; }
    }
    tx.commit()?;
    Ok(true)
}

pub(crate) const SIDEBAR_ICONS: &[&str] = &[
    "folder", "workspace", "topic", "terminal", "file", "chat", "tasks", "tools", "palette",
    "sparkle", "activity", "bug", "plug", "puzzle", "shield", "lock", "pin", "bell",
    "edit", "clock", "cpu", "link", "attach", "inbox", "briefcase", "rocket", "book", "mail",
    "code", "gamepad", "zap", "brain",
];
// The v3 tints come from the design tokens (ink is none); the older hues stay valid for icons saved before.
pub(crate) const SIDEBAR_COLORS: &[&str] = &[
    "ink", "accent", "cool", "ok", "warn", "pen-red", "pen-amber", "pen-green", "pen-blue",
    "amber", "rose", "violet", "blue", "teal", "green", "sky",
];
// The tints alone, without the older hues: what Choose icons with AI may pick.
pub(crate) const SIDEBAR_TINTS: &[&str] = SIDEBAR_COLORS.split_at(9).0;
pub(crate) const SIDEBAR_EMOJI: &[&str] = &[
    "🚀", "🧭", "🌱", "⚡", "🌙", "⭐", "🔥", "✨", "🪐", "🛰️", "💡", "🛠️", "🔧", "🔬", "💻", "⌨️",
    "📁", "📚", "📝", "📌", "📎", "📦", "📊", "🎯", "🎨", "🎬", "🧩", "🤖", "🛡️", "🔑", "💎", "🏷️",
    "🌍", "🌊", "⛰️", "☁️", "🍃", "🌵", "🐙", "🦊",
];
const SIDEBAR_IMAGE_LIMIT: usize = 2 * 1024 * 1024;

fn sidebar_image_mime(ext: &str) -> Option<&'static str> {
    Some(match ext {
        "png" => "image/png",
        "jpg" | "jpeg" => "image/jpeg",
        "webp" => "image/webp",
        "svg" => "image/svg+xml",
        "gif" => "image/gif",
        _ => return None,
    })
}

fn sidebar_image_ext(file: &str) -> Option<&str> {
    let (id, ext) = file.split_once('.')?;
    if id.len() != 32 || !id.bytes().all(|byte| byte.is_ascii_hexdigit()) { return None; }
    sidebar_image_mime(ext).map(|_| ext)
}

fn sidebar_svg(bytes: &[u8]) -> bool {
    let Ok(text) = std::str::from_utf8(bytes) else { return false; };
    let mut text = text.trim_start_matches('\u{feff}').trim();
    if let Some(declaration) = text.strip_prefix("<?xml ") {
        let Some((_, rest)) = declaration.split_once("?>") else { return false; };
        text = rest.trim_start();
    }
    while let Some(comment) = text.strip_prefix("<!--") {
        let Some((_, rest)) = comment.split_once("-->") else { return false; };
        text = rest.trim_start();
    }
    let Some((tag, rest)) = text.strip_prefix('<').and_then(|root| root.split_once('>')) else { return false; };
    let mut fields = tag.trim_end_matches('/').split_ascii_whitespace();
    let Some(root) = fields.next() else { return false; };
    let attr = match root.split_once(':') {
        None if root == "svg" => "xmlns".to_owned(),
        Some((prefix, "svg")) if !prefix.is_empty() => format!("xmlns:{prefix}"),
        _ => return false,
    };
    let namespace = fields.filter_map(|field| field.strip_prefix(&attr)).any(|field| {
        field == r#"="http://www.w3.org/2000/svg""# || field == "='http://www.w3.org/2000/svg'"
    });
    namespace && ((tag.ends_with('/') && rest.is_empty()) || rest.trim_end().ends_with(&format!("</{root}>")))
}

fn validate_sidebar_image(ext: &str, bytes: &[u8]) -> std::result::Result<(), &'static str> {
    if bytes.len() > SIDEBAR_IMAGE_LIMIT { return Err("sidebar.icon.error.size"); }
    let valid = match ext {
        "png" => bytes.starts_with(&[137, 80, 78, 71, 13, 10, 26, 10])
            && bytes.get(12..16) == Some(b"IHDR") && bytes.len() >= 45
            && bytes.get(bytes.len() - 8..bytes.len() - 4) == Some(b"IEND"),
        "jpg" | "jpeg" => bytes.starts_with(&[255, 216, 255])
            && bytes.get(3..).is_some_and(|body| body.windows(2).any(|pair| pair == [255, 217])),
        "webp" => bytes.starts_with(b"RIFF") && bytes.get(8..12) == Some(b"WEBP")
            && matches!(bytes.get(12..16), Some(b"VP8 " | b"VP8L" | b"VP8X"))
            && bytes.get(4..8).is_some_and(|size| u32::from_le_bytes(size.try_into().unwrap()) as usize == bytes.len() - 8),
        "gif" => (bytes.starts_with(b"GIF87a") || bytes.starts_with(b"GIF89a")) && bytes.len() >= 14 && bytes.last() == Some(&0x3b),
        "svg" => sidebar_svg(bytes),
        _ => false,
    };
    if valid { Ok(()) } else { Err("sidebar.icon.error.format") }
}

fn rename_sidebar_icon(db: &Connection, kind: &str, from: &str, to: &str) -> Result<()> {
    if db.execute("UPDATE OR IGNORE sidebar_icon SET name = ? WHERE kind = ? AND name = ?", params![to, kind, from])? == 0 {
        db.execute("DELETE FROM sidebar_icon WHERE kind = ? AND name = ?", params![kind, from])?;
    }
    Ok(())
}

fn project_exists(db: &Connection, kind: &str, name: &str) -> Result<bool> {
    Ok(db.query_row(if kind == "workspace" {
        "SELECT EXISTS(SELECT 1 FROM group_workspace WHERE workspace = ?1 COLLATE NOCASE
                       UNION ALL SELECT 1 FROM workspace_parent WHERE name = ?1 OR parent = ?1 COLLATE NOCASE
                       UNION ALL SELECT 1 FROM session_org WHERE space = ?1 COLLATE NOCASE
                       UNION ALL SELECT 1 FROM project_meta WHERE kind = ?2 AND name = ?1
                       UNION ALL SELECT 1 FROM sidebar_icon WHERE kind = ?2 AND name = ?1)"
    } else {
        "SELECT EXISTS(SELECT 1 FROM sessions s LEFT JOIN session_org o ON o.session_id = s.id
                       WHERE s.cwd = ?1 COLLATE NOCASE AND NULLIF(o.space, '') IS NULL
                       UNION ALL SELECT 1 FROM session_group WHERE name = ?1 COLLATE NOCASE
                       UNION ALL SELECT 1 FROM session_auto a LEFT JOIN session_org o USING(session_id)
                       WHERE a.topic = ?1 COLLATE NOCASE AND NULLIF(o.space, '') IS NULL
                         AND NOT EXISTS(SELECT 1 FROM session_group g WHERE g.session_id = a.session_id)
                       UNION ALL SELECT 1 FROM group_workspace WHERE name = ?1
                       UNION ALL SELECT 1 FROM group_parent WHERE name = ?1 OR parent = ?1 COLLATE NOCASE
                       UNION ALL SELECT 1 FROM project_meta WHERE kind = ?2 AND name = ?1
                       UNION ALL SELECT 1 FROM sidebar_icon WHERE kind = ?2 AND name = ?1)"
    }, params![name, kind], |row| row.get(0))?)
}

fn save_sidebar_icon(db: &Connection, dir: &Path, kind: &str, name: &str, icon: Option<Value>, upload: Option<&str>) -> Result<()> {
    let max = match kind { "workspace" => 40, "group" => 500, _ => 0 };
    if name.is_empty() || name.encode_utf16().count() > max {
        return Err(crate::i18n::t("error.invalid-request", &[]).into());
    }
    // File writes and cleanup share the same lock, including across Deck instances.
    let tx = rusqlite::Transaction::new_unchecked(db, TransactionBehavior::Immediate)?;
    let Some(icon) = icon else {
        tx.execute("DELETE FROM sidebar_icon WHERE kind = ? AND name = ?", params![kind, name])?;
        tx.commit()?;
        return Ok(());
    };
    let invalid = || crate::i18n::t("error.invalid-request", &[]);
    if !project_exists(&tx, kind, name)? { return Err(invalid().into()); }
    let style = icon["type"].as_str().ok_or_else(invalid)?;
    let color = icon["color"].as_str().filter(|color| SIDEBAR_COLORS.contains(color)).ok_or_else(invalid)?;
    let value = icon["value"].as_str().ok_or_else(invalid)?;
    let mut new_file = None;
    let value = match (style, upload) {
        ("icon", None) if SIDEBAR_ICONS.contains(&value) => value.to_owned(),
        ("emoji", None) if SIDEBAR_EMOJI.contains(&value) => value.to_owned(),
        ("image", None) if sidebar_image_ext(value).is_some() => {
            let existing: Option<String> = tx.query_row(
                "SELECT json_extract(icon, '$.value') FROM sidebar_icon WHERE kind = ? AND name = ? AND json_extract(icon, '$.type') = 'image'",
                params![kind, name], |row| row.get(0),
            ).optional()?;
            if existing.as_deref() != Some(value) { return Err(invalid().into()); }
            value.to_owned()
        }
        ("image", Some(encoded)) => {
            if encoded.len() > SIDEBAR_IMAGE_LIMIT.div_ceil(3) * 4 {
                return Err(crate::i18n::t("sidebar.icon.error.size", &[]).into());
            }
            let bytes = STANDARD.decode(encoded).map_err(|_| crate::i18n::t("sidebar.icon.error.format", &[]))?;
            validate_sidebar_image(value, &bytes).map_err(|key| crate::i18n::t(key, &[]))?;
            let mut id = [0u8; 16];
            getrandom::fill(&mut id).map_err(|error| error.to_string())?;
            let file = format!("{}.{value}", id.iter().map(|byte| format!("{byte:02x}")).collect::<String>());
            fs::create_dir_all(dir)?;
            let path = dir.join(&file);
            let mut output = fs::File::options().write(true).create_new(true).open(&path)?;
            let result = output.write_all(&bytes).and_then(|()| output.sync_all());
            drop(output);
            if let Err(error) = result {
                let _ = fs::remove_file(&path);
                return Err(error.into());
            }
            new_file = Some(path);
            file
        }
        _ => return Err(invalid().into()),
    };
    let icon = json!({"type": style, "value": value, "color": color});
    let result = tx.execute(
        "INSERT INTO sidebar_icon (kind, name, icon) VALUES (?, ?, ?) ON CONFLICT(kind, name) DO UPDATE SET icon = excluded.icon",
        params![kind, name, icon.to_string()],
    ).and_then(|_| tx.commit());
    if result.is_err() {
        if let Some(path) = new_file { let _ = fs::remove_file(path); }
    }
    Ok(result?)
}

fn sidebar_image_dir(app: &AppHandle) -> tauri::Result<PathBuf> {
    Ok(app.path().app_data_dir()?.join("sidebar-icons"))
}

fn prune_sidebar_images(app: &AppHandle, db: &Connection) {
    let prune = || -> Result<()> {
        let dir = sidebar_image_dir(app)?;
        if !dir.exists() { return Ok(()); }
        let tx = rusqlite::Transaction::new_unchecked(db, TransactionBehavior::Immediate)?;
        let mut live: HashSet<String> = {
            let mut query = tx.prepare("SELECT json_extract(icon, '$.value') FROM sidebar_icon WHERE json_extract(icon, '$.type') = 'image'")?;
            let rows = query.query_map([], |row| row.get(0))?;
            rows.collect::<rusqlite::Result<_>>()?
        };
        live.extend(app.state::<Index>().project_snapshots.lock().unwrap().images.iter().cloned());
        for entry in fs::read_dir(dir)? {
            let entry = entry?;
            let file = entry.file_name();
            if file.to_str().is_some_and(|file| sidebar_image_ext(file).is_some() && !live.contains(file)) {
                fs::remove_file(entry.path())?;
            }
        }
        tx.commit()?;
        Ok(())
    };
    if let Err(error) = prune() { crate::debug_log!("index", "Sidebar icon cleanup failed: {error}"); }
}

#[tauri::command]
pub async fn sidebar_icon_set(app: AppHandle, kind: String, name: String, icon: Option<Value>, upload: Option<String>) -> std::result::Result<(), String> {
    let dir = sidebar_image_dir(&app).map_err(|error| error.to_string())?;
    let (send, receive) = mpsc::channel();
    let index = app.state::<Index>();
    let cleanup = app.clone();
    index.run(move |db, _| {
        let result = save_sidebar_icon(db, &dir, &kind, trim(&name), icon, upload.as_deref());
        if result.is_ok() { prune_sidebar_images(&cleanup, db); }
        let changed = result.is_ok();
        let _ = send.send(result.map_err(|error| error.to_string()));
        Ok(changed)
    });
    tauri::async_runtime::spawn_blocking(move || receive.recv().map_err(|_| crate::i18n::t("error.invalid-request", &[]))?)
        .await.map_err(|error| error.to_string())?
}

#[tauri::command]
pub async fn sidebar_icon_image(app: AppHandle, file: String) -> std::result::Result<String, String> {
    tauri::async_runtime::spawn_blocking(move || {
        let ext = sidebar_image_ext(&file).ok_or_else(|| crate::i18n::t("sidebar.icon.error.format", &[]))?;
        let dir = sidebar_image_dir(&app).map_err(|error| error.to_string())?;
        let mut bytes = Vec::new();
        fs::File::open(dir.join(&file)).and_then(|image| image.take((SIDEBAR_IMAGE_LIMIT + 1) as u64).read_to_end(&mut bytes))
            .map_err(|error| error.to_string())?;
        validate_sidebar_image(ext, &bytes).map_err(|key| crate::i18n::t(key, &[]))?;
        Ok(format!("data:{};base64,{}", sidebar_image_mime(ext).unwrap(), STANDARD.encode(bytes)))
    }).await.map_err(|error| error.to_string())?
}

fn save_session_title(db: &Connection, id: &str, title: Option<&str>) -> Result<()> {
    if !is_uuid(id) { return Err(crate::i18n::t("error.invalid-request", &[]).into()); }
    if let Some(title) = title.map(trim) {
        if title.is_empty() || title.encode_utf16().count() > 120 {
            return Err(crate::i18n::t("error.invalid-request", &[]).into());
        }
        let changed = db.execute("INSERT INTO session_title (session_id, title)
            SELECT id, ?2 FROM sessions WHERE id = ?1
            ON CONFLICT(session_id) DO UPDATE SET title = excluded.title", params![id, title])?;
        if changed == 0 { return Err(crate::i18n::t("error.invalid-request", &[]).into()); }
    } else {
        db.execute("DELETE FROM session_title WHERE session_id = ?", [id])?;
    }
    Ok(())
}

fn save_project_meta(db: &Connection, kind: &str, name: &str, description: &str, folder: Option<&str>, position: Option<i64>) -> Result<()> {
    let name = trim(name);
    if name.is_empty() || !matches!(kind, "workspace" | "group" | "chat") { return Err("Invalid project kind or name".into()); }
    if description.is_empty() && folder.is_none() && position.is_none() {
        db.execute("DELETE FROM project_meta WHERE kind = ? AND name = ?", params![kind, name])?;
    } else {
        db.execute("INSERT INTO project_meta (kind, name, description, folder, position) VALUES (?, ?, ?, ?, ?)
            ON CONFLICT(kind, name) DO UPDATE SET description = excluded.description, folder = excluded.folder, position = excluded.position",
            params![kind, name, description, folder, position])?;
    }
    Ok(())
}

fn rename_project_meta(db: &Connection, kind: &str, from: &str, to: &str) -> Result<()> {
    if db.execute("UPDATE OR IGNORE project_meta SET name = ? WHERE kind = ? AND name = ?", params![to, kind, from])? == 0 {
        db.execute("DELETE FROM project_meta WHERE kind = ? AND name = ?", params![kind, from])?;
    }
    Ok(())
}

fn group_lineage(db: &Connection, group: &str) -> Result<Vec<String>> {
    let mut find = db.prepare("SELECT parent FROM group_parent WHERE name = ?")?;
    let mut seen = HashSet::new();
    let mut path = Vec::new();
    let mut at = Some(group.to_owned());
    while let Some(name) = at {
        if !seen.insert(name.to_ascii_lowercase()) { return Err("Group nesting would create a cycle".into()); }
        at = find.query_row([&name], |row| row.get::<_, String>(0)).optional()?;
        path.push(name);
    }
    Ok(path)
}

fn group_workspace(db: &Connection, group: &str) -> Result<Option<(String, String)>> {
    Ok(db.query_row("SELECT workspace, origin FROM group_workspace WHERE name = ?", [group],
        |row| Ok((row.get(0)?, row.get(1)?))).optional()?)
}

fn set_group_workspace_tree(db: &Connection, group: &str, placement: Option<(&str, &str)>) -> Result<()> {
    const TREE: &str = "WITH RECURSIVE tree(name) AS (
        SELECT ?1 COLLATE NOCASE
        UNION SELECT g.name FROM group_parent g JOIN tree t ON g.parent = t.name COLLATE NOCASE
    )";
    if let Some((workspace, origin)) = placement.filter(|(workspace, _)| !workspace.is_empty()) {
        db.execute(&format!("{TREE} INSERT OR REPLACE INTO group_workspace (name, workspace, origin)
            SELECT name, ?2, ?3 FROM tree"), params![group, workspace, origin])?;
    } else {
        db.execute(&format!("{TREE} DELETE FROM group_workspace WHERE name IN (SELECT name FROM tree)"), [group])?;
    }
    Ok(())
}

fn save_group_parent(db: &Connection, name: &str, parent: Option<&str>) -> Result<()> {
    let name = trim(name);
    let parent = parent.map(trim);
    if name.is_empty() || name.encode_utf16().count() > 500
        || parent.is_some_and(|parent| parent.is_empty() || parent.encode_utf16().count() > 500) {
        return Err("Invalid group name".into());
    }
    let tx = rusqlite::Transaction::new_unchecked(db, TransactionBehavior::Immediate)?;
    if let Some(parent) = parent {
        let path = group_lineage(&tx, parent)?;
        if path.iter().any(|ancestor| ancestor.eq_ignore_ascii_case(name)) { return Err("Group nesting would create a cycle".into()); }
        let placement = group_workspace(&tx, path.last().unwrap())?;
        tx.execute("INSERT OR REPLACE INTO group_parent (name, parent) VALUES (?, ?)", params![name, parent])?;
        set_group_workspace_tree(&tx, name, placement.as_ref().map(|(workspace, origin)| (workspace.as_str(), origin.as_str())))?;
    } else {
        tx.execute("DELETE FROM group_parent WHERE name = ?", [name])?;
    }
    tx.commit()?;
    Ok(())
}

pub fn rename_workspace(db: &Connection, from: &str, to: &str) -> Result<bool> {
    let (from, to) = (trim(from), trim(to));
    if from.is_empty() || to.is_empty() || from.encode_utf16().count() > 40 || to.encode_utf16().count() > 40 { return Ok(false); }
    let tx = db.unchecked_transaction()?;
    apply_workspace_rename(&tx, from, to)?;
    tx.commit()?;
    Ok(true)
}

fn apply_workspace_rename(db: &Connection, from: &str, to: &str) -> Result<()> {
    db.execute("UPDATE group_workspace SET workspace = ?, origin = 'user' WHERE workspace = ? COLLATE NOCASE", params![to, from])?;
    db.execute("UPDATE session_org SET space = ? WHERE space = ? COLLATE NOCASE", params![to, from])?;
    db.execute("UPDATE OR REPLACE workspace_parent SET name = ? WHERE name = ? COLLATE NOCASE", params![to, from])?;
    db.execute("UPDATE workspace_parent SET parent = ? WHERE parent = ? COLLATE NOCASE", params![to, from])?;
    db.execute("DELETE FROM workspace_parent WHERE name = parent COLLATE NOCASE", [])?;
    rename_project_meta(db, "workspace", from, to)?;
    rename_sidebar_icon(db, "workspace", from, to)?;
    Ok(())
}

pub fn delete_workspace(db: &Connection, name: &str) -> Result<bool> {
    let name = trim(name);
    if name.is_empty() || name.encode_utf16().count() > 40 { return Ok(false); }
    let tx = db.unchecked_transaction()?;
    remove_workspace_parent(&tx, name)?;
    tx.execute("DELETE FROM group_workspace WHERE workspace = ? COLLATE NOCASE", [name])?;
    tx.execute("UPDATE session_org SET space = NULL WHERE space = ? COLLATE NOCASE", [name])?;
    tx.execute("DELETE FROM project_meta WHERE kind = 'workspace' AND name = ?", [name])?;
    tx.execute("DELETE FROM sidebar_icon WHERE kind = 'workspace' AND name = ?", [name])?;
    tx.commit()?;
    Ok(true)
}

fn remove_workspace_parent(db: &Connection, name: &str) -> Result<()> {
    let up: Option<String> = db.query_row("SELECT parent FROM workspace_parent WHERE name = ?", [name], |r| r.get(0)).optional()?;
    if let Some(up) = up.filter(|s| !s.is_empty()) {
        db.execute("UPDATE workspace_parent SET parent = ? WHERE parent = ? COLLATE NOCASE", params![up, name])?;
    } else { db.execute("DELETE FROM workspace_parent WHERE parent = ? COLLATE NOCASE", [name])?; }
    db.execute("DELETE FROM workspace_parent WHERE name = ?", [name])?;
    Ok(())
}

pub fn save_workspace_parent(db: &Connection, name: &str, parent: &str) -> Result<bool> {
    let (name, parent) = (trim(name), trim(parent));
    if name.is_empty() || name.encode_utf16().count() > 40 || parent.encode_utf16().count() > 40 { return Ok(false); }
    if parent.is_empty() {
        db.execute("DELETE FROM workspace_parent WHERE name = ?", [name])?;
        return Ok(true);
    }
    let mut find = db.prepare("SELECT parent FROM workspace_parent WHERE name = ?")?;
    let mut seen = HashSet::new();
    let mut at = Some(parent.to_owned());
    while let Some(current) = at.filter(|s| !s.is_empty()) {
        if !seen.insert(current.to_lowercase()) { break; }
        if current.to_lowercase() == name.to_lowercase() { return Ok(false); }
        at = find.query_row([current], |r| r.get::<_, String>(0)).optional()?;
    }
    db.execute("INSERT OR REPLACE INTO workspace_parent (name, parent) VALUES (?, ?)", params![name, parent])?;
    Ok(true)
}

pub fn rename_group(db: &Connection, ids: &Value, from: &str, to: &str) -> Result<bool> {
    let (from, to) = (trim(from), trim(to));
    if from.is_empty() || from.encode_utf16().count() > 500 || to.is_empty() || to.encode_utf16().count() > 120 { return Ok(false); }
    let tx = db.unchecked_transaction()?;
    if !valid_group_edit_ids(&tx, ids, from)? { return Ok(false); }
    tx.execute("UPDATE session_group SET name = ? WHERE name = ? COLLATE NOCASE", params![to, from])?;
    for id in ids.as_array().unwrap() {
        tx.execute("INSERT OR REPLACE INTO session_group (session_id, name) VALUES (?, ?)", params![id.as_str(), to])?;
    }
    if tx.execute("UPDATE OR IGNORE group_workspace SET name = ? WHERE name = ?", params![to, from])? == 0 {
        tx.execute("DELETE FROM group_workspace WHERE name = ?", [from])?;
    }
    if tx.execute("UPDATE OR IGNORE group_parent SET name = ? WHERE name = ?", params![to, from])? == 0 {
        tx.execute("DELETE FROM group_parent WHERE name = ?", [from])?;
    }
    tx.execute("UPDATE group_parent SET parent = ? WHERE parent = ? COLLATE NOCASE", params![to, from])?;
    tx.execute("DELETE FROM group_parent WHERE name = ? AND parent = ? COLLATE NOCASE", params![to, to])?;
    let path = group_lineage(&tx, to)?;
    let placement = group_workspace(&tx, path.last().unwrap())?;
    set_group_workspace_tree(&tx, to, placement.as_ref().map(|(workspace, origin)| (workspace.as_str(), origin.as_str())))?;
    rename_project_meta(&tx, "group", from, to)?;
    rename_sidebar_icon(&tx, "group", from, to)?;
    tx.commit()?;
    Ok(true)
}

fn valid_group_edit_ids(db: &Connection, ids: &Value, name: &str) -> Result<bool> {
    if ids.as_array().is_some_and(Vec::is_empty) {
        return Ok(!db.query_row("SELECT EXISTS(SELECT 1 FROM session_group WHERE name = ? COLLATE NOCASE)", [name],
            |row| row.get::<_, bool>(0))?);
    }
    Ok(valid_ids(ids))
}

pub fn delete_group(db: &Connection, ids: &Value, group: &str) -> Result<bool> {
    let group = trim(group);
    if group.is_empty() || group.encode_utf16().count() > 500 { return Ok(false); }
    let tx = db.unchecked_transaction()?;
    if !valid_group_edit_ids(&tx, ids, group)? { return Ok(false); }
    let parent: Option<String> = tx.query_row("SELECT parent FROM group_parent WHERE name = ?", [group], |r| r.get(0)).optional()?;
    let ids = ids.to_string();
    if let Some(parent) = &parent {
        tx.execute("UPDATE group_parent SET parent = ? WHERE parent = ? COLLATE NOCASE", params![parent, group])?;
        tx.execute("UPDATE session_org SET space = NULL WHERE session_id IN (
            SELECT session_id FROM session_group WHERE name = ?1 COLLATE NOCASE UNION SELECT value FROM json_each(?2)
        )", params![group, ids])?;
    } else {
        tx.execute("DELETE FROM group_parent WHERE parent = ? COLLATE NOCASE", [group])?;
        if let Some((workspace, _)) = group_workspace(&tx, group)?.filter(|(workspace, _)| !workspace.is_empty()) {
            tx.execute("INSERT INTO session_org (session_id, pinned, space, tags)
                SELECT session_id, 0, ?3, '[]' FROM (
                    SELECT session_id FROM session_group WHERE name = ?1 COLLATE NOCASE UNION SELECT value FROM json_each(?2)
                ) WHERE true
                ON CONFLICT(session_id) DO UPDATE SET space = excluded.space WHERE session_org.space IS NULL OR session_org.space = ''",
                params![group, ids, workspace])?;
        }
    }
    let target = parent.as_deref().unwrap_or("");
    tx.execute("UPDATE session_group SET name = ? WHERE name = ? COLLATE NOCASE", params![target, group])?;
    tx.execute("INSERT OR REPLACE INTO session_group (session_id, name) SELECT value, ? FROM json_each(?)", params![target, ids])?;
    tx.execute("DELETE FROM group_parent WHERE name = ?", [group])?;
    tx.execute("DELETE FROM group_workspace WHERE name = ?", [group])?;
    tx.execute("DELETE FROM project_meta WHERE kind = 'group' AND name = ?", [group])?;
    tx.execute("DELETE FROM sidebar_icon WHERE kind = 'group' AND name = ?", [group])?;
    tx.commit()?;
    Ok(true)
}

pub fn save_workspace(db: &Connection, group: Option<&str>, workspace: Option<&str>) -> Result<bool> {
    let (Some(group), Some(workspace)) = (group, workspace) else { return Ok(false) };
    let (group, workspace) = (trim(group), trim(workspace));
    if group.is_empty() || group.encode_utf16().count() > 500 || workspace.encode_utf16().count() > 40 { return Ok(false); }
    let tx = rusqlite::Transaction::new_unchecked(db, TransactionBehavior::Immediate)?;
    let path = group_lineage(&tx, group)?;
    let root = path.last().unwrap();
    let name: String = if path.len() == 1 { root.clone() } else {
        tx.query_row("SELECT COALESCE((SELECT name FROM group_workspace WHERE name = ?1), ?1)", [root], |row| row.get(0))?
    };
    set_group_workspace_tree(&tx, &name, Some((workspace, "user")))?;
    tx.commit()?;
    Ok(true)
}

#[cfg(test)]
fn convert_project(db: &Connection, kind: &str, name: &str, parent: Option<&str>) -> Result<()> {
    let tx = rusqlite::Transaction::new_unchecked(db, TransactionBehavior::Immediate)?;
    apply_project_conversion(&tx, kind, name, parent)?;
    tx.commit()?;
    Ok(())
}

fn apply_project_conversion(db: &Connection, kind: &str, name: &str, parent: Option<&str>) -> Result<()> {
    let name = trim(name);
    let target = match kind {
        "group" => "workspace",
        "workspace" => "group",
        _ => return Err("Invalid project kind".into()),
    };
    if name.is_empty() { return Err("Invalid project name".into()); }
    if project_exists(db, target, name)? { return Err(format!("A {target} named {name} already exists").into()); }
    if !project_exists(db, kind, name)? { return Err(format!("No {kind} named {name} exists").into()); }
    if kind == "group" {
        db.execute("INSERT INTO session_org (session_id, pinned, space, tags)
            SELECT session_id, 0, ?1, '[]' FROM (
                SELECT session_id FROM session_group WHERE name = ?1 COLLATE NOCASE
                UNION SELECT a.session_id FROM session_auto a LEFT JOIN session_org o USING(session_id)
                    WHERE a.topic = ?1 COLLATE NOCASE AND NULLIF(o.space, '') IS NULL
                    AND NOT EXISTS(SELECT 1 FROM session_group g WHERE g.session_id = a.session_id)
            ) WHERE true ON CONFLICT(session_id) DO UPDATE SET space = excluded.space", [name])?;
        db.execute("DELETE FROM session_group WHERE name = ? COLLATE NOCASE", [name])?;
        let children = all(db, "SELECT name FROM group_parent WHERE parent = ? COLLATE NOCASE", [name])?;
        db.execute("DELETE FROM group_parent WHERE name = ?1 OR parent = ?1 COLLATE NOCASE", [name])?;
        for child in children {
            set_group_workspace_tree(db, child["name"].as_str().unwrap(), Some((name, "user")))?;
        }
        db.execute("DELETE FROM group_workspace WHERE name = ?", [name])?;
    } else {
        let placement = if let Some(parent) = parent.map(trim) {
            if parent.is_empty() || parent.eq_ignore_ascii_case(name) { return Err("Invalid parent group".into()); }
            let path = group_lineage(db, parent)?;
            let placement = group_workspace(db, path.last().unwrap())?;
            if placement.as_ref().is_some_and(|(workspace, _)| workspace.eq_ignore_ascii_case(name)) {
                return Err("Group nesting would create a cycle".into());
            }
            db.execute("INSERT INTO group_parent (name, parent) VALUES (?, ?)", params![name, parent])?;
            placement
        } else { None };
        db.execute("INSERT OR REPLACE INTO session_group (session_id, name)
            SELECT session_id, ? FROM session_org WHERE space = ? COLLATE NOCASE", params![name, name])?;
        db.execute("UPDATE session_org SET space = NULL WHERE space = ? COLLATE NOCASE", [name])?;
        db.execute("INSERT INTO group_parent (name, parent)
            SELECT w.name, ?1 FROM group_workspace w WHERE w.workspace = ?1 COLLATE NOCASE
            AND NOT EXISTS(SELECT 1 FROM group_parent p WHERE p.name = w.name)", [name])?;
        set_group_workspace_tree(db, name, placement.as_ref().map(|(workspace, origin)| (workspace.as_str(), origin.as_str())))?;
        remove_workspace_parent(db, name)?;
    }
    db.execute("UPDATE project_meta SET kind = ? WHERE kind = ? AND name = ?", params![target, kind, name])?;
    db.execute("UPDATE sidebar_icon SET kind = ? WHERE kind = ? AND name = ?", params![target, kind, name])?;
    if !project_exists(db, target, name)? {
        db.execute("INSERT INTO project_meta (kind, name) VALUES (?, ?)", params![target, name])?;
    }
    Ok(())
}

#[derive(Deserialize)]
pub struct ProjectPosition {
    name: String,
    description: String,
    folder: Option<String>,
    position: i64,
}

fn place_project_sessions(db: &Connection, placements: &[ProjectPlacement], positions: &[ProjectPosition]) -> Result<()> {
    apply_project_placements(db, placements)?;
    for entry in positions {
        save_project_meta(db, "chat", &entry.name, &entry.description, entry.folder.as_deref(), Some(entry.position))?;
    }
    Ok(())
}

#[derive(Deserialize)]
struct ConvertedGroup {
    name: String,
    position: i64,
}

#[derive(Deserialize)]
pub struct ProjectConversion {
    kind: String,
    name: String,
    rename: Option<String>,
    parent: Option<String>,
    workspace: Option<String>,
    description: String,
    folder: Option<String>,
    position: i64,
    #[serde(default)]
    groups: Vec<ConvertedGroup>,
    #[serde(default)]
    placements: Vec<ProjectPlacement>,
}

fn convert_project_layout(db: &Connection, conversion: &ProjectConversion) -> Result<()> {
    let ProjectConversion { kind, name, rename, parent, workspace, description, folder, position, groups, placements } = conversion;
    let name = trim(name);
    let invalid = || crate::i18n::t("error.invalid-request", &[]);
    if kind == "group" {
        let target = rename.as_deref().map(trim).unwrap_or(name);
        if target.is_empty() || target.encode_utf16().count() > 40 || parent.is_some() || workspace.is_some() {
            return Err(invalid().into());
        }
        if !target.eq_ignore_ascii_case(name) && project_exists(db, "workspace", target)? {
            return Err(format!("A workspace named {target} already exists").into());
        }
        apply_project_conversion(db, kind, name, None)?;
        if target != name {
            apply_workspace_rename(db, name, target)?;
        }
        save_project_meta(db, "workspace", target, description, folder.as_deref(), Some(*position))?;
        for group in groups {
            let child = trim(&group.name);
            if child.is_empty() || child.encode_utf16().count() > 500 || project_exists(db, "group", child)? {
                return Err(invalid().into());
            }
            save_project_meta(db, "group", child, "", None, Some(group.position))?;
            set_group_workspace_tree(db, child, Some((target, "user")))?;
        }
        apply_project_placements(db, placements)?;
    } else {
        if kind != "workspace" || rename.is_some() || !groups.is_empty() || !placements.is_empty()
            || (parent.is_some() && workspace.is_some()) {
            return Err(invalid().into());
        }
        apply_project_conversion(db, kind, name, parent.as_deref())?;
        save_project_meta(db, "group", name, description, folder.as_deref(), Some(*position))?;
        if let Some(workspace) = workspace.as_deref().map(trim) {
            if workspace.is_empty() || workspace.encode_utf16().count() > 40 || workspace.eq_ignore_ascii_case(name)
                || !project_exists(db, "workspace", workspace)? {
                return Err(invalid().into());
            }
            set_group_workspace_tree(db, name, Some((workspace, "user")))?;
        }
    }
    Ok(())
}

fn update_project_layout(db: &Connection, indexing: bool, update: impl FnOnce(&Connection) -> Result<()>) -> Result<Value> {
    let tx = rusqlite::Transaction::new_unchecked(db, TransactionBehavior::Immediate)?;
    update(&tx)?;
    let next = listed(&tx, indexing)?;
    tx.commit()?;
    Ok(next)
}

const PROJECT_TABLES: &[(&str, &[&str])] = &[
    ("session_org", &["session_id", "space"]),
    ("session_group", &["session_id", "name"]),
    ("group_workspace", &["name", "workspace", "origin"]),
    ("workspace_parent", &["name", "parent"]),
    ("group_parent", &["name", "parent"]),
    ("project_meta", &["kind", "name", "description", "folder", "position"]),
    ("sidebar_icon", &["kind", "name", "icon"]),
];

#[cfg(test)]
fn snapshot_projects(db: &Connection) -> Result<Value> {
    snapshot_project_writes(db, &[])
}

fn snapshot_project_writes(db: &Connection, writes: &[ProjectWrite]) -> Result<Value> {
    let tx = db.unchecked_transaction()?;
    let mut snapshot = json!({});
    for &(table, columns) in PROJECT_TABLES {
        let columns = columns.join(", ");
        snapshot[table] = Value::Array(all(&tx, &format!("SELECT {columns} FROM {table} ORDER BY {columns}"), [])?);
    }
    let mut titles = serde_json::Map::new();
    for write in writes {
        if let ProjectWrite::SessionsSetTitle { id, .. } = write {
            if titles.contains_key(id) { continue; }
            let title: Option<String> = tx.query_row("SELECT title FROM session_title WHERE session_id = ?", [id], |row| row.get(0)).optional()?;
            titles.insert(id.clone(), json!(title));
        }
    }
    if !titles.is_empty() { snapshot["session_title"] = Value::Object(titles); }
    tx.commit()?;
    Ok(snapshot)
}

fn restore_projects(db: &Connection, snapshot: &Value) -> Result<()> {
    use rusqlite::types::Value as SqlValue;

    let invalid = || "Invalid Projects snapshot";
    let tx = rusqlite::Transaction::new_unchecked(db, TransactionBehavior::Immediate)?;
    for &(table, columns) in PROJECT_TABLES {
        let rows = snapshot[table].as_array().ok_or_else(invalid)?;
        let insert = if table == "session_org" {
            // Undo placement while retaining pin and tag edits.
            let rows = snapshot[table].to_string();
            tx.execute("DELETE FROM session_org WHERE pinned = 0 AND tags = '[]'
                AND session_id NOT IN (SELECT json_extract(value, '$.session_id') FROM json_each(?))", [&rows])?;
            tx.execute("UPDATE session_org SET space = NULL
                WHERE session_id NOT IN (SELECT json_extract(value, '$.session_id') FROM json_each(?))", [&rows])?;
            "INSERT INTO session_org (session_id, space, pinned, tags) VALUES (?, ?, 0, '[]')
                ON CONFLICT(session_id) DO UPDATE SET space = excluded.space".to_owned()
        } else {
            tx.execute(&format!("DELETE FROM {table}"), [])?;
            let bindings = vec!["?"; columns.len()].join(", ");
            format!("INSERT INTO {table} ({}) VALUES ({bindings})", columns.join(", "))
        };
        let mut insert = tx.prepare(&insert)?;
        let mut session_ids = HashSet::new();
        for row in rows {
            if !row.as_object().is_some_and(|fields| fields.len() == columns.len()) { return Err(invalid().into()); }
            let mut values = Vec::with_capacity(columns.len());
            for &column in columns {
                let value = row.get(column).ok_or_else(invalid)?;
                values.push(match (column, value) {
                    ("position", Value::Number(number)) => SqlValue::Integer(number.as_i64().ok_or_else(invalid)?),
                    ("space" | "folder" | "position", Value::Null) => SqlValue::Null,
                    ("icon", Value::String(raw)) => {
                        let icon: Value = serde_json::from_str(raw)?;
                        let color = icon["color"].as_str().ok_or_else(invalid)?;
                        let value = icon["value"].as_str().ok_or_else(invalid)?;
                        let valid = match icon["type"].as_str() {
                            Some("icon") => SIDEBAR_ICONS.contains(&value),
                            Some("emoji") => SIDEBAR_EMOJI.contains(&value),
                            Some("image") => sidebar_image_ext(value).is_some(),
                            _ => false,
                        };
                        if !valid || !SIDEBAR_COLORS.contains(&color) { return Err(invalid().into()); }
                        SqlValue::Text(raw.clone())
                    }
                    (column, Value::String(value)) if !matches!(column, "position" | "icon") => SqlValue::Text(value.clone()),
                    _ => return Err(invalid().into()),
                });
            }
            if table == "session_org" && !session_ids.insert(row["session_id"].as_str().unwrap()) { return Err(invalid().into()); }
            insert.execute(rusqlite::params_from_iter(values))?;
        }
    }
    if let Some(titles) = snapshot.get("session_title") {
        for (id, title) in titles.as_object().ok_or_else(invalid)? {
            if title.is_null() {
                tx.execute("DELETE FROM session_title WHERE session_id = ?", [id])?;
            } else {
                tx.execute("INSERT OR REPLACE INTO session_title (session_id, title) VALUES (?, ?)",
                    params![id, title.as_str().ok_or_else(invalid)?])?;
            }
        }
    }
    for row in snapshot["group_parent"].as_array().unwrap() {
        group_lineage(&tx, row["name"].as_str().unwrap())?;
    }
    let inconsistent: bool = tx.query_row("SELECT EXISTS(
        SELECT 1 FROM group_parent g LEFT JOIN group_workspace child ON child.name = g.name
        LEFT JOIN group_workspace parent ON parent.name = g.parent WHERE child.workspace IS NOT parent.workspace
    )", [], |row| row.get(0))?;
    if inconsistent { return Err("Inconsistent group workspaces in Projects snapshot".into()); }
    tx.commit()?;
    Ok(())
}

// The indexer thread, as Electron's worker: scan, then the sidebar's edits and the watcher's changes in arrival order, each followed by a publish.
type Job = Box<dyn FnOnce(&Connection, &mut Option<LastLink>) -> Result<bool> + Send>;

enum Msg {
    Job(Job),
    RefreshMoves(mpsc::Sender<std::result::Result<(), String>>),
    Changed(PathBuf),
    Stop,
}

// frugal: the sidebar shows the newest sessions plus every organized one and every open chat, and never cuts a chat in half; the palette and resume use all of them.
const SIDEBAR_LIMIT: usize = 500;
// Past the newest 500, each topic and folder still keeps its newest few, so a busy project never hides a quieter one.
const PER_GROUP: usize = 20;
const DEBOUNCE: Duration = Duration::from_secs(1);

#[derive(Default, PartialEq)]
enum SidebarUpdate {
    #[default]
    Idle,
    Scheduled,
    Sending,
}

impl SidebarUpdate {
    fn request(&mut self) -> bool {
        std::mem::replace(self, Self::Scheduled) == Self::Idle
    }

    fn finish(&mut self) -> bool {
        if *self == Self::Scheduled { return false; }
        *self = Self::Idle;
        true
    }
}

#[derive(Default)]
struct ProjectSnapshots {
    last_id: u64,
    snapshots: VecDeque<(String, Arc<Value>)>,
    // Undo can restore image references after they disappear from sidebar_icon.
    images: HashSet<String>,
}

impl ProjectSnapshots {
    fn insert(&mut self, snapshot: Arc<Value>) -> Result<String> {
        self.last_id = self.last_id.checked_add(1).ok_or("Projects snapshot ID limit reached")?;
        let id = self.last_id.to_string();
        if self.snapshots.len() == 8 {
            self.snapshots.pop_front();
        }
        self.snapshots.push_back((id.clone(), snapshot));
        Ok(id)
    }

    fn get(&self, id: &str) -> std::result::Result<Arc<Value>, String> {
        self.snapshots.iter().find(|(saved, _)| saved == id).map(|(_, snapshot)| snapshot.clone())
            .ok_or_else(|| crate::i18n::t("projects.error.snapshot-expired", &[]))
    }
}

fn snapshot_group_ids<'a>(snapshot: &'a Value, group: &str) -> impl Iterator<Item = &'a str> {
    let group = group.to_lowercase();
    snapshot["session_group"].as_array().unwrap().iter()
        .filter(move |row| row["name"].as_str().is_some_and(|name| name.to_lowercase() == group))
        .filter_map(|row| row["session_id"].as_str())
}

pub struct Index {
    state: Mutex<Value>,
    early: Mutex<Value>,
    sidebar_update: Mutex<SidebarUpdate>,
    jobs: Mutex<Option<mpsc::Sender<Msg>>>,
    sidebar_days: AtomicU64,
    project_snapshots: Mutex<ProjectSnapshots>,
    sent: Mutex<SentSessions>,
}

// The last session list the page got: each id with the hash of its whole session.
#[derive(Default)]
struct SentSessions {
    rev: u64,
    sessions: Vec<(String, u64)>,
}

// What turns `old` into `new`: the ids that are gone, and the positions in `new` to insert. The rest keep their order.
fn session_delta<'a>(old: &'a [(String, u64)], new: &[(String, u64)]) -> (Vec<&'a str>, Vec<usize>) {
    let before: HashMap<&str, u64> = old.iter().map(|(id, hash)| (id.as_str(), *hash)).collect();
    let after: HashMap<&str, u64> = new.iter().map(|(id, hash)| (id.as_str(), *hash)).collect();
    let removed = old.iter().map(|(id, _)| id.as_str()).filter(|id| !after.contains_key(id)).collect();
    let mut moved = HashSet::new();
    let mut changed = Vec::new();
    let mut next = 0;
    for (at, (id, hash)) in new.iter().enumerate() {
        if before.get(id.as_str()) != Some(hash) {
            changed.push(at);
            continue;
        }
        while old.get(next).is_some_and(|(id, hash)| after.get(id.as_str()) != Some(hash) || moved.contains(id.as_str())) {
            next += 1;
        }
        if old.get(next).is_some_and(|(kept, _)| kept == id) {
            next += 1;
        } else {
            moved.insert(id.as_str());
            changed.push(at);
        }
    }
    (removed, changed)
}

impl Default for Index {
    fn default() -> Self {
        let state = json!({ "indexing": true, "sessions": [], "error": null, "ambiguous": [], "modelJoins": 0, "workspaces": {},
            "workspaceParents": {}, "groupParents": {}, "projectMeta": {"workspace": {}, "group": {}, "chat": {}}, "modelWorkspaces": 0 });
        Index { state: Mutex::new(state), early: Mutex::default(), sidebar_update: Mutex::default(), jobs: Mutex::new(None),
            sidebar_days: AtomicU64::new(0),
            project_snapshots: Mutex::default(), sent: Mutex::default() }
    }
}

impl Index {
    fn send(&self, msg: Msg) -> std::result::Result<(), String> {
        self.jobs.lock().unwrap().as_ref().ok_or("Session index is unavailable")?
            .send(msg).map_err(|_| "Session index is unavailable".into())
    }

    pub(crate) fn run(&self, job: impl FnOnce(&Connection, &mut Option<LastLink>) -> Result<bool> + Send + 'static) {
        let _ = self.send(Msg::Job(Box::new(job)));
    }

    // On the index's own connection: a chat start never waits for deck.db while a scan writes to it.
    pub(crate) fn mark_opened(&self, id: &str) {
        let id = id.to_owned();
        self.run(move |db, _| { save_deck_sessions(db, &[id])?; Ok(false) });
    }

    // Numbers the list in `snapshot`; a page that holds the previous one gets only the difference.
    fn send_sessions(&self, snapshot: &mut Value, base: Option<u64>) {
        let list: Vec<(String, u64)> = snapshot["sessions"].as_array().into_iter().flatten().map(|session| {
            let mut hash = DefaultHasher::new();
            session.hash(&mut hash);
            (session["id"].as_str().unwrap_or_default().to_owned(), hash.finish())
        }).collect();
        let mut sent = self.sent.lock().unwrap();
        if base == Some(sent.rev) {
            let (removed, changed) = session_delta(&sent.sessions, &list);
            if changed.len() * 2 <= list.len() {
                let changed: Vec<Value> = changed.into_iter().map(|at| json!([at, snapshot["sessions"][at].take()])).collect();
                snapshot["delta"] = json!({ "removed": removed, "changed": changed });
                if let Some(snapshot) = snapshot.as_object_mut() {
                    snapshot.remove("sessions");
                }
            }
        }
        sent.rev += 1;
        sent.sessions = list;
        snapshot["rev"] = json!(sent.rev);
    }

    pub fn get(&self, key: &str) -> Value {
        self.state.lock().unwrap()[key].clone()
    }

    fn with_launch_index<T>(&self, read: impl FnOnce(&Value) -> T) -> T {
        let state = self.state.lock().unwrap();
        if state["cached"] == true { read(&state) } else { read(&self.early.lock().unwrap()) }
    }

    pub fn session(&self, id: &str) -> Option<Value> {
        self.with_launch_index(|index| index["sessions"].as_array()?.iter().find(|s| s["id"] == id).cloned())
    }

    pub(crate) fn archived_chat_ids(&self, id: &str) -> Option<Value> {
        self.with_launch_index(|index| {
            let sessions = index["sessions"].as_array()?;
            let chat = &sessions.iter().find(|s| s["id"] == id && s["archived"] == true)?["chatId"];
            Some(json!(sessions.iter().filter(|s| &s["chatId"] == chat).map(|s| &s["id"]).collect::<Vec<_>>()))
        })
    }

    pub fn has_cwd(&self, cwd: &str) -> bool {
        self.state.lock().unwrap()["sessions"].as_array().is_some_and(|all| all.iter().any(|s| s["cwd"] == cwd))
    }

    pub fn set_group(&self, id: String, name: String) {
        self.run(move |db, _| save_group(db, &id, Some(&name)));
    }

    pub fn workspaces_of(&self, space: &Value, topic: Option<&str>, folder: &str) -> Vec<String> {
        self.with_launch_index(|index| workspaces_of(index, space, topic, folder))
    }

    // Like the sidebar, a chat's group and workspace come from any of its sessions, so a session continued from it has them too.
    pub fn chat_place(&self, id: &str) -> (Option<String>, Value) {
        self.with_launch_index(|index| chat_place(index, id))
    }
}

fn chat_place(index: &Value, id: &str) -> (Option<String>, Value) {
    let all = index["sessions"].as_array().map(Vec::as_slice).unwrap_or_default();
    let Some(chat) = all.iter().find(|s| s["id"] == id).map(|s| &s["chatId"]) else { return (None, Value::Null) };
    let first = |field: &str| all.iter().filter(|s| &s["chatId"] == chat).map(|s| &s[field]).find(|v| !v.is_null()).cloned();
    let topic = first("userGroup").or_else(|| first("topic")).and_then(|t| t.as_str().map(str::to_owned)).filter(|t| !t.is_empty());
    (topic, first("space").unwrap_or(Value::Null))
}

// main.js:293-301: the chat's workspace, then each workspace it is nested in, as the sidebar places it.
fn workspaces_of(index: &Value, space: &Value, topic: Option<&str>, folder: &str) -> Vec<String> {
    let lower = |map: &Value| -> HashMap<String, String> {
        map.as_object().into_iter().flatten().filter_map(|(k, v)| Some((k.to_lowercase(), v.as_str()?.to_owned()))).collect()
    };
    let (workspaces, parents) = (lower(&index["workspaces"]), lower(&index["workspaceParents"]));
    let mut at = if space.is_null() {
        topic.and_then(|t| workspaces.get(&t.to_lowercase())).or_else(|| workspaces.get(&folder.to_lowercase())).cloned()
    } else {
        space.as_str().map(str::to_owned)
    };
    let mut chain = Vec::new();
    while let Some(name) = at.filter(|name| !name.is_empty() && chain.len() < 50) {
        at = parents.get(&name.to_lowercase()).cloned();
        chain.push(name);
    }
    chain
}

fn sidebar(index: &Value, since: Option<&str>, live: impl Fn(&str) -> bool) -> Value {
    let sessions = index["sessions"].as_array().map(Vec::as_slice).unwrap_or_default();
    let mut seen: HashMap<String, usize> = HashMap::new();
    let mut early = |key: String| {
        let n = seen.entry(key).or_default();
        *n += 1;
        *n <= PER_GROUP
    };
    // Archived sessions show in the Archived view, unless open.
    let sessions: Vec<&Value> = sessions.iter().filter(|s| s["archived"] != true || live(s["id"].as_str().unwrap_or_default())).collect();
    let mut chats = HashSet::new();
    let mut recent = 0;
    for s in &sessions {
        let open = live(s["id"].as_str().unwrap_or_default());
        let organized = s["pinned"] == true || ["space", "userGroup"].iter().any(|key| s[*key].as_str().is_some_and(|name| !name.is_empty())) || s["tags"].as_array().is_some_and(|tags| !tags.is_empty());
        // Pinned chats and chats the user put in a space, a group or under a tag show whatever their age.
        if since.is_some_and(|since| s["lastAt"].as_str().is_none_or(|at| at < since)) && !open && !organized { continue; }
        let topic = early(format!("t:{}", s["topic"].as_str().unwrap_or_default()));
        let folder = early(format!("f:{}", s["cwd"].as_str().unwrap_or_default()));
        // A chat with a topic lists with its whole group; the caps only trim chats without one.
        let grouped = s["topic"].as_str().is_some_and(|name| !name.is_empty());
        if topic || folder || recent < SIDEBAR_LIMIT || grouped || organized || open {
            chats.insert(s["chatId"].as_str().unwrap_or_default());
        }
        recent += 1;
    }
    let mut out: serde_json::Map<_, _> = index.as_object().into_iter().flatten().filter(|(key, _)| *key != "sessions").map(|(k, v)| (k.clone(), v.clone())).collect();
    out.insert("externalCount".into(), json!(index["sessions"].as_array().into_iter().flatten().filter(|s| s["deck"] == false).count()));
    out.insert("sessions".into(), json!(sessions.iter().filter(|s| chats.contains(s["chatId"].as_str().unwrap_or_default())).collect::<Vec<_>>()));
    Value::Object(out)
}

fn sidebar_of(app: &AppHandle) -> Value {
    let chats = app.state::<Chats>();
    let index = app.state::<Index>();
    let days = index.sidebar_days.load(Ordering::Relaxed);
    let since = (days != 0).then(|| {
        let now = SystemTime::now().duration_since(UNIX_EPOCH).unwrap_or_default();
        crate::elevated::iso(now.as_millis().saturating_sub(u128::from(days) * 86_400_000) as u64)
    });
    let live = chats.live_ids();
    let state = index.state.lock().unwrap();
    let mut snapshot = sidebar(&state, since.as_deref(), |id| live.contains(id));
    snapshot["days"] = json!(days);
    snapshot
}

// Also sent when the open chats change, so a new chat shows in the sidebar before its first turn is indexed.
pub fn changed(app: &AppHandle) {
    if !app.state::<Index>().sidebar_update.lock().unwrap().request() { return; }
    let app = app.clone();
    thread::spawn(move || {
        let index = app.state::<Index>();
        loop {
            thread::sleep(Duration::from_millis(100));
            *index.sidebar_update.lock().unwrap() = SidebarUpdate::Sending;
            // Only the news: the list itself is megabytes, and as an event it would hold up the terminals' output on the main thread.
            let ready = { let state = index.state.lock().unwrap(); state["cached"] == true || !state["error"].is_null() };
            if ready { let _ = app.emit("sessions:changed", [(); 0]); }
            if index.sidebar_update.lock().unwrap().finish() { break; }
        }
    });
}

pub(crate) fn publish(app: &AppHandle, next: Value) {
    {
        let index = app.state::<Index>();
        let mut state = index.state.lock().unwrap();
        state["error"] = Value::Null;
        if state["cached"] != true && next["cached"] == true {
            *index.early.lock().unwrap() = Value::Null;
        }
        if let Value::Object(next) = next { state.as_object_mut().unwrap().extend(next); }
    }
    changed(app);
}

fn listed(db: &Connection, indexing: bool) -> Result<Value> {
    let mut index = list_index(db)?;
    index["cached"] = json!(true);
    index["indexing"] = json!(indexing);
    index["progress"] = Value::Null;
    Ok(index)
}

// Also restarts it, as Electron's startIndexer, when an account's projects folder joins or leaves the roots.
pub fn start(app: AppHandle) {
    let (jobs, inbox) = mpsc::channel();
    if let Some(old) = app.state::<Index>().jobs.lock().unwrap().replace(jobs.clone()) {
        let _ = old.send(Msg::Stop);
    }
    thread::spawn(move || {
        if let Err(error) = index_loop(&app, jobs, inbox) {
            publish(&app, json!({ "indexing": false, "progress": null, "error": error.to_string() }));
        }
    });
}

fn claude_roots(home: &Path) -> Vec<PathBuf> {
    crate::accounts::Accounts::new(home.to_owned(), home.join(".codex")).claude_accounts()
        .iter().map(|a| Path::new(a["configDir"].as_str().unwrap()).join("projects")).collect()
}

fn all_session_roots(home: &Path, roots: &[PathBuf]) -> Vec<PathBuf> {
    // Archive copies come after the live roots, so a transcript still on disk wins.
    roots.iter().cloned().chain(roots.iter().filter_map(|root| archive::mirror(home, root))).collect()
}

fn index_loop(app: &AppHandle, jobs: mpsc::Sender<Msg>, inbox: mpsc::Receiver<Msg>) -> Result<()> {
    let home = PathBuf::from(std::env::var_os("USERPROFILE").ok_or_else(|| crate::i18n::t("error.no-user-folder", &[]))?);
    let roots = claude_roots(&home);
    let data = home.join(".frugale").join("deck");
    fs::create_dir_all(&data)?;
    let file = data.join("deck.db").to_string_lossy().into_owned();
    let journal = data.join("moves.jsonl");
    let all_roots = all_session_roots(&home, &roots);
    let scanning = ScanRoots::new(all_roots.iter().cloned());
    let watched_journal = journal.clone();
    let watched_data = data.clone();
    let mut watcher = notify::recommended_watcher(move |event: notify::Result<notify::Event>| {
        for path in event.map(|event| event.paths).unwrap_or_default() {
            if path == watched_journal || path.parent() != Some(watched_data.as_path()) {
                let _ = jobs.send(Msg::Changed(path));
            }
        }
    })?;
    watcher.watch(&data, RecursiveMode::NonRecursive)?;
    for root in scanning.unique.iter().filter(|root| roots.contains(root) && root.exists()) {
        watcher.watch(root, RecursiveMode::Recursive)?;
    }

    let started = Instant::now();
    let mut last_link = None;
    let mut held = VecDeque::new();
    let db = until_free(|| {
        let mut moves = Ok(false);
        let db = open_serving(&file, &mut [
            &mut |db| { prune_sidebar_images(app, db); Ok(()) },
            &mut |db| {
                moves = match ingest_folder_moves(db, &all_roots, &journal) {
                    Err(error) if is_busy(&*error) => return Err(error),
                    result => result,
                };
                Ok(())
            },
            &mut |db| {
                publish(app, listed(db, true)?);
                crate::debug_log!("index", "Cached sidebar ready in {:?}", started.elapsed());
                Ok(())
            },
        ], |db| serve_jobs(db, &inbox, &mut held, &mut last_link, |next| report(app, next)))?;
        let mut last = Instant::now();
        let mut last_publish = last;
        let mut publish_every = Duration::from_secs(1);
        let mut published_changes = db.total_changes();
        let changed = scan_roots(&db, &scanning, |done, total| {
            if last.elapsed() >= Duration::from_secs(1) && done < total {
                last = Instant::now();
                let progress = json!({ "done": done, "total": total });
                app.state::<Index>().state.lock().unwrap()["progress"] = progress.clone();
                let _ = app.emit("sessions:progress", [progress]);
            }
        }, Some(&mut || {
            serve_jobs(&db, &inbox, &mut held, &mut last_link, |next| report(app, next));
            // The newest transcripts come first, so a chat missing from the cached list shows after the first second. Listing
            // takes longer than indexing a batch: at most a tenth of the scan goes to it.
            if db.total_changes() != published_changes && last_publish.elapsed() >= publish_every {
                let listing = Instant::now();
                report(app, listed(&db, true));
                published_changes = db.total_changes();
                publish_every = Duration::from_secs(1).max(listing.elapsed() * 10);
                last_publish = Instant::now();
            }
        }))?;
        if changed { publish(app, listed(&db, false)?); }
        else { publish(app, json!({ "indexing": false, "progress": null })); }
        if let Err(error) = moves { report(app, Err(error)); }
        Ok(db)
    }, |error| {
        crate::debug_log!("index", "Waiting for deck.db: {error}");
        publish(app, json!({ "indexing": true }));
    }, RETRY)?;
    crate::debug_log!("index", "Startup scan and sidebar ready in {:?}", started.elapsed());

    // Subagent transcripts live one level deeper and are not sessions.
    let live_roots: HashSet<_> = roots.iter().map(|root| scan_key(root)).collect();
    let session_file = |path: &Path| path.extension().is_some_and(|ext| ext == "jsonl")
        && path.parent().and_then(Path::parent).is_some_and(|root| live_roots.contains(&scan_key(root)));
    let rescan = |held: &mut VecDeque<Msg>, last_link: &mut Option<LastLink>| {
        scan_roots(&db, &ScanRoots::new(all_roots.iter().cloned()), |_, _| {}, Some(&mut || serve_jobs(&db, &inbox, held, last_link, |next| {
            report(app, next.map(|mut next| { next["indexing"] = json!(false); next }))
        })))
    };
    let refresh_moves = |held: &mut VecDeque<Msg>, last_link: &mut Option<LastLink>| -> Result<Option<Value>> {
        if !ingest_folder_moves(&db, &all_roots, &journal)? { return Ok(None); }
        rescan(held, last_link)?;
        Ok(Some(listed(&db, false)?))
    };

    let mut pending = HashSet::new();
    let mut due: Option<Instant> = None;
    loop {
        let msg = match (held.pop_front(), due) {
            (Some(msg), _) => Ok(msg),
            (None, Some(at)) => inbox.recv_timeout(at.saturating_duration_since(Instant::now())),
            (None, None) => inbox.recv().map_err(|_| RecvTimeoutError::Disconnected),
        };
        match msg {
            Ok(Msg::Job(job)) => match job(&db, &mut last_link) {
                Ok(true) => report(app, listed(&db, false)),
                Ok(false) => {}
                Err(error) => report(app, Err(error)),
            },
            Ok(Msg::RefreshMoves(reply)) => {
                let result = refresh_moves(&mut held, &mut last_link);
                let ready = result.as_ref().map(|_| ()).map_err(|error| error.to_string());
                if let Some(next) = result.transpose() { report(app, next); }
                let _ = reply.send(ready);
            }
            Ok(Msg::Changed(path)) if path == journal => {
                if let Some(next) = refresh_moves(&mut held, &mut last_link).transpose() { report(app, next); }
            }
            Ok(Msg::Changed(path)) if session_file(&path) => {
                pending.insert(path);
                due.get_or_insert_with(|| Instant::now() + DEBOUNCE);
            }
            Ok(Msg::Changed(_)) => {}
            Ok(Msg::Stop) => return Ok(()),
            Err(RecvTimeoutError::Timeout) => {
                due = None;
                let mut handoffs = Vec::new();
                let mut changed = Vec::new();
                let swept = pending.drain().try_for_each(|path| {
                    let file = path.to_string_lossy();
                    let synced = sync_file(&db, &file, Some(&mut handoffs));
                    let stored: Option<String> = db.query_row("SELECT file FROM sessions WHERE id = ?", [session_id(&file)], |r| r.get(0)).optional()?;
                    if let Some(stored) = stored.filter(|stored| scanning.file_key(stored) == scanning.file_key(&file)) {
                        if path.exists() {
                            changed.push(stored);
                        } else if synced.is_err() && !Path::new(&stored).exists() {
                            let copy = [&stored, file.as_ref()].into_iter()
                                .filter_map(|file| archive::copy_path(&home, Path::new(file))).find(|copy| copy.exists());
                            match copy {
                                Some(copy) => { sync_file(&db, &copy.to_string_lossy(), None)?; }
                                None => remove_session(&db, &stored, None)?,
                            }
                        }
                    }
                    Ok(())
                });
                handoff::offer_handoffs(app, handoffs);
                // The Deck's copy follows the transcript at once, not only when Claude Code would delete it.
                if let Ok(files) = archivable_among(&db, &changed) {
                    if !files.is_empty() {
                        let (app, home) = (app.clone(), home.clone());
                        thread::spawn(move || archive::copy_all(&app, &home, &files, archive::IDLE));
                    }
                }
                report(app, swept.and_then(|()| listed(&db, false)));
            }
            Err(RecvTimeoutError::Disconnected) => return Ok(()),
        }
    }
}

type StartupStep<'a> = &'a mut dyn FnMut(&Connection) -> Result<()>;

// `serve` runs as soon as the schema is ready and after each step, so edits do not wait for the whole startup.
fn open_serving(file: &str, steps: &mut [StartupStep], mut serve: impl FnMut(&Connection)) -> Result<Connection> {
    let db = open_index(file)?;
    serve(&db);
    for step in steps {
        step(&db)?;
        serve(&db);
    }
    Ok(db)
}

// Edits run during a full scan, in arrival order; every other message waits in `held` until it ends.
fn serve_jobs(db: &Connection, inbox: &mpsc::Receiver<Msg>, held: &mut VecDeque<Msg>, last_link: &mut Option<LastLink>, mut publish: impl FnMut(Result<Value>)) {
    for msg in inbox.try_iter() {
        match msg {
            Msg::Job(job) => match job(db, last_link) {
                Ok(true) => publish(listed(db, true)),
                Ok(false) => {}
                Err(error) => publish(Err(error)),
            },
            other => held.push_back(other),
        }
    }
}

// A failed write or read shows as the sidebar error until the next change, instead of stopping the index.
fn report(app: &AppHandle, next: Result<Value>) {
    if let Err(error) = &next { crate::debug_log!("index", "error: {error:#}"); }
    publish(app, next.unwrap_or_else(|error| json!({ "error": error.to_string() })));
}

const RETRY: Duration = Duration::from_secs(5);

// Another instance can hold deck.db past busy_timeout at startup; waiting beats an index that stays dead until restart.
fn until_free<T>(mut attempt: impl FnMut() -> Result<T>, mut busy: impl FnMut(&dyn std::error::Error), pause: Duration) -> Result<T> {
    loop {
        match attempt() {
            Err(error) if is_busy(&*error) => {
                busy(&*error);
                thread::sleep(pause);
            }
            done => return done,
        }
    }
}

fn is_busy(error: &(dyn std::error::Error + 'static)) -> bool {
    use rusqlite::ErrorCode::{DatabaseBusy, DatabaseLocked};
    matches!(error.downcast_ref::<rusqlite::Error>().and_then(|e| e.sqlite_error_code()), Some(DatabaseBusy | DatabaseLocked))
}

#[tauri::command]
pub async fn sessions_get(app: AppHandle, days: u64, view: Option<crate::session_views::SidebarOptions>) -> std::result::Result<Value, String> {
    let days = if matches!(days, 0 | 7 | 30 | 90) { days } else { 0 };
    app.state::<Index>().sidebar_days.store(days, Ordering::Relaxed);
    tauri::async_runtime::spawn_blocking(move || {
        let mut snapshot = sidebar_of(&app);
        if let Some(view) = view {
            let base = view.base;
            snapshot["sidebar"] = crate::session_views::sidebar(&mut snapshot, view);
            app.state::<Index>().send_sessions(&mut snapshot, base);
        }
        snapshot
    }).await.map_err(|error| error.to_string())
}

#[tauri::command]
pub async fn sessions_projects(app: AppHandle, options: crate::session_views::ProjectOptions) -> std::result::Result<Value, String> {
    tauri::async_runtime::spawn_blocking(move || {
        let snapshot = app.state::<Index>().state.lock().unwrap().clone();
        crate::session_views::projects(&snapshot, options)
    }).await.map_err(|error| error.to_string())
}

#[tauri::command]
pub async fn sessions_all(app: AppHandle, ids: Option<HashSet<String>>) -> std::result::Result<Value, String> {
    tauri::async_runtime::spawn_blocking(move || {
        let index = app.state::<Index>();
        let state = index.state.lock().unwrap();
        match ids {
            None => state["sessions"].clone(),
            Some(ids) => sessions_matching(&state, &ids),
        }
    }).await.map_err(|error| error.to_string())
}

fn sessions_matching(index: &Value, ids: &HashSet<String>) -> Value {
    json!(index["sessions"].as_array().into_iter().flatten().filter(|s| s["id"].as_str().is_some_and(|id| ids.contains(id))).collect::<Vec<_>>())
}

#[tauri::command]
pub async fn sessions_saved(app: AppHandle, ids: Vec<String>) -> Value {
    let result = tauri::async_runtime::spawn_blocking(move || -> std::result::Result<Value, String> {
        if ids.len() > 200 || ids.iter().any(|id| !is_uuid(id)) { return Err("Invalid saved session IDs".into()); }
        if ids.is_empty() { return Ok(json!([])); }
        let ids = ids.into_iter().collect();
        let index = app.state::<Index>();
        {
            let state = index.state.lock().unwrap();
            if state["cached"] == true { return Ok(sessions_matching(&state, &ids)); }
        }
        let early = (|| -> Result<Value> {
            let db = open_read()?;
            let tx = db.unchecked_transaction()?;
            list_index_for(&tx, Some(&ids))
        })().map_err(|error| error.to_string())?;
        let state = index.state.lock().unwrap();
        if state["cached"] == true { return Ok(sessions_matching(&state, &ids)); }
        let sessions = sessions_matching(&early, &ids);
        *index.early.lock().unwrap() = early;
        Ok(sessions)
    }).await.map_err(|error| error.to_string()).and_then(|result| result);
    result.unwrap_or_else(|error| {
        crate::debug_log!("index", "Could not read saved sessions: {error}");
        json!([])
    })
}

// The palette's search: ranked chats, each with the words around the match in its messages.
#[tauri::command]
pub async fn sessions_find(app: AppHandle, query: String) -> std::result::Result<Vec<Value>, String> {
    if query.encode_utf16().count() > 500 { return Ok(Vec::new()); }
    tauri::async_runtime::spawn_blocking(move || {
        (|| -> Result<Vec<Value>> {
            let sessions = app.state::<Index>().get("sessions");
            let accounts = if query.to_lowercase().contains("account:") {
                let home = PathBuf::from(std::env::var_os("USERPROFILE").ok_or_else(|| crate::i18n::t("error.no-user-folder", &[]))?);
                crate::accounts::Accounts::new(home.clone(), home.join(".codex")).claude_accounts()
            } else { Vec::new() };
            find_text(&open_read()?, sessions.as_array().map_or(&[][..], Vec::as_slice), &query, &accounts)
        })().map_err(|e| e.to_string())
    }).await.map_err(|e| e.to_string())?
}

#[tauri::command]
pub async fn sessions_search(query: String) -> std::result::Result<Vec<String>, String> {
    tauri::async_runtime::spawn_blocking(move || open_read().and_then(|db| search_text(&db, &query)).map_err(|e| e.to_string()))
        .await.map_err(|e| e.to_string())?
}

#[tauri::command]
pub fn import_sessions(index: State<Index>, ids: Vec<String>) -> std::result::Result<(), String> {
    if ids.len() > 100000 || ids.iter().any(|id| id.is_empty()) {
        return Err(crate::i18n::t("error.invalid-session-ids", &[]));
    }
    mark_deck_sessions(&ids).map_err(|e| e.to_string())?;
    index.run(|_, _| Ok(true));
    Ok(())
}

#[tauri::command]
pub fn sessions_organize(index: State<Index>, id: String, organization: Value) {
    index.run(move |db, _| save_organization(db, &id, &organization));
}

#[tauri::command]
pub fn sessions_set_group(index: State<Index>, id: String, name: Option<String>) {
    index.run(move |db, _| save_group(db, &id, name.as_deref()));
}

#[tauri::command]
pub async fn sessions_set_workspace(app: AppHandle, group: Option<String>, workspace: Option<String>) -> std::result::Result<(), String> {
    project_job(&app, true, move |db| {
        if !save_workspace(db, group.as_deref(), workspace.as_deref())? {
            return Err(crate::i18n::t("error.invalid-request", &[]).into());
        }
        Ok(())
    }).await
}

#[tauri::command]
pub fn workspaces_set_parent(index: State<Index>, name: String, parent: String) {
    index.run(move |db, _| save_workspace_parent(db, &name, &parent));
}

// How long a Projects call waits for the index thread to take it, e.g. while another process holds deck.db.
const JOB_START: Duration = Duration::from_secs(10);

#[cfg(test)]
fn queue_job<T: Send + 'static>(index: &Index, job: impl FnOnce(&Connection) -> Result<T> + Send + 'static) -> impl FnOnce(Duration) -> std::result::Result<T, String> {
    let wait = enqueue_project_job(index, job, |_| {});
    move |timeout| wait(Some(timeout))
}

fn enqueue_project_job<T: Send + 'static>(
    index: &Index,
    job: impl FnOnce(&Connection) -> Result<T> + Send + 'static,
    publish: impl FnOnce(&Connection) + Send + 'static,
) -> impl FnOnce(Option<Duration>) -> std::result::Result<T, String> {
    let (reply, result) = mpsc::channel();
    let claimed = Arc::new(AtomicBool::new(false));
    let taken = claimed.clone();
    index.run(move |db, _| {
        if taken.swap(true, Ordering::SeqCst) { return Ok(false); }
        let outcome = job(db).map_err(|error| error.to_string());
        if outcome.is_ok() { publish(db); }
        let _ = reply.send(outcome);
        Ok(false)
    });
    move |timeout| {
        let gone = || "Session index is unavailable".to_owned();
        let Some(timeout) = timeout else { return result.recv().map_err(|_| gone())?; };
        match result.recv_timeout(timeout) {
            Ok(outcome) => outcome,
            Err(RecvTimeoutError::Disconnected) => Err(gone()),
            // Claiming it here cancels it: a write reported as failed must not land later.
            Err(RecvTimeoutError::Timeout) if !claimed.swap(true, Ordering::SeqCst) => Err(crate::i18n::t("error.index-busy", &[])),
            Err(RecvTimeoutError::Timeout) => result.recv().map_err(|_| gone())?,
        }
    }
}

async fn project_job<T: Send + 'static>(app: &AppHandle, changed: bool, job: impl FnOnce(&Connection) -> Result<T> + Send + 'static) -> std::result::Result<T, String> {
    wait_project_job(app, changed, Some(JOB_START), job).await
}

async fn wait_project_job<T: Send + 'static>(
    app: &AppHandle, changed: bool, timeout: Option<Duration>,
    job: impl FnOnce(&Connection) -> Result<T> + Send + 'static,
) -> std::result::Result<T, String> {
    let publish_to = app.clone();
    let wait = enqueue_project_job(&app.state::<Index>(), job, move |db| {
        if changed {
            let indexing = publish_to.state::<Index>().get("indexing") == true;
            report(&publish_to, listed(db, indexing));
        }
    });
    tauri::async_runtime::spawn_blocking(move || wait(timeout)).await.map_err(|error| error.to_string())?
}

pub(crate) async fn save_folder_move(
    app: &AppHandle, from: PathBuf, to: PathBuf,
    owners: Vec<crate::projects_move::OwnerMove>, undoing: bool,
) -> std::result::Result<(), String> {
    let publish_to = app.clone();
    // The folder has already moved: wait behind the scan it caused instead of giving up.
    wait_project_job(app, false, None, move |db| {
        let home = PathBuf::from(std::env::var_os("USERPROFILE").ok_or_else(|| crate::i18n::t("error.no-user-folder", &[]))?);
        let roots = all_session_roots(&home, &claude_roots(&home));
        let journal = home.join(".frugale").join("deck").join("moves.jsonl");
        let ingested = ingest_pending_moves(db, &roots, &journal);
        let indexing = publish_to.state::<Index>().get("indexing") == true;
        let (next, recorded) = save_moved_folders(db, indexing, &roots, from, to, &owners, undoing)?;
        // Refresh the moved transcripts before the renderer reopens its chats.
        let refreshed = if recorded || ingested {
            scan_roots(db, &ScanRoots::new(roots), |_, _| {}, None)
                .and_then(|changed| if changed { listed(db, indexing).map(Some) } else { Ok(None) })
        } else {
            Ok(None)
        };
        match refreshed {
            Ok(updated) => publish(&publish_to, updated.unwrap_or(next)),
            Err(error) => {
                publish(&publish_to, next);
                return Err(error);
            }
        }
        Ok(())
    }).await
}

#[derive(Deserialize)]
#[serde(tag = "write", rename_all = "snake_case")]
pub enum ProjectWrite {
    SessionsSetTitle { id: String, title: Option<String> },
    ProjectsMetaSet { kind: String, name: String, description: String, folder: Option<String>, position: Option<i64> },
    GroupsSetParent { name: String, parent: Option<String> },
    SessionsSetWorkspace { group: Option<String>, workspace: Option<String> },
    WorkspacesSetParent { name: String, parent: String },
    SidebarIconSet { kind: String, name: String, icon: Option<Value>, upload: Option<String> },
    WorkspacesRename { from: String, to: String },
    GroupsRename { ids: Value, from: String, to: String },
    WorkspacesDelete { name: String },
    GroupsDelete { ids: Value, group: String, merge_target: Option<String> },
    SessionsPlace { placements: Vec<ProjectPlacement>, positions: Option<Vec<ProjectPosition>> },
    ProjectsConvertLayout { conversion: ProjectConversion },
}

struct ProjectChange {
    id: String,
    index: Value,
    prune_images: bool,
    scope_renames: Vec<(&'static str, String, String)>,
}

fn change_projects(db: &Connection, dir: Option<&Path>, snapshots: &Mutex<ProjectSnapshots>, writes: Vec<ProjectWrite>, indexing: bool) -> Result<ProjectChange> {
    let snapshot = Arc::new(snapshot_project_writes(db, &writes)?);
    let mut images = Vec::new();
    for row in snapshot["sidebar_icon"].as_array().unwrap() {
        let icon: Value = serde_json::from_str(row["icon"].as_str().unwrap())?;
        if icon["type"] == "image" {
            if let Some(file) = icon["value"].as_str() { images.push(file.to_owned()); }
        }
    }

    let save_placements = |placements: &[ProjectPlacement], positions: &[ProjectPosition]| -> Result<()> {
        if placements.is_empty() && positions.is_empty() { return Ok(()); }
        let tx = rusqlite::Transaction::new_unchecked(db, TransactionBehavior::Immediate)?;
        place_project_sessions(&tx, placements, positions)?;
        tx.commit()?;
        Ok(())
    };
    let result = (|| -> Result<ProjectChange> {
        let invalid = || crate::i18n::t("error.invalid-request", &[]);
        let mut prune_images = false;
        let mut scope_renames = Vec::new();
        let mut unindexed = Vec::new();
        for write in writes {
            match write {
                ProjectWrite::SessionsSetTitle { id, title } => save_session_title(db, &id, title.as_deref())?,
                ProjectWrite::ProjectsMetaSet { kind, name, description, folder, position } =>
                    save_project_meta(db, &kind, &name, &description, folder.as_deref(), position)?,
                ProjectWrite::GroupsSetParent { name, parent } => save_group_parent(db, &name, parent.as_deref())?,
                ProjectWrite::SessionsSetWorkspace { group, workspace } => {
                    if !save_workspace(db, group.as_deref(), workspace.as_deref())? { return Err(invalid().into()); }
                }
                ProjectWrite::WorkspacesSetParent { name, parent } => { save_workspace_parent(db, &name, &parent)?; }
                ProjectWrite::SidebarIconSet { kind, name, icon, upload } => {
                    save_sidebar_icon(db, dir.ok_or("Missing sidebar image directory")?, &kind, trim(&name), icon, upload.as_deref())?;
                    prune_images = true;
                }
                ProjectWrite::WorkspacesRename { from, to } => {
                    if !rename_workspace(db, &from, &to)? { return Err(invalid().into()); }
                    scope_renames.push(("workspace", from, to));
                    prune_images = true;
                }
                ProjectWrite::GroupsRename { ids, from, to } => {
                    if !rename_group(db, &ids, &from, &to)? { return Err(invalid().into()); }
                    scope_renames.push(("group", from, to));
                    prune_images = true;
                }
                ProjectWrite::WorkspacesDelete { name } => { prune_images |= delete_workspace(db, &name)?; }
                ProjectWrite::GroupsDelete { mut ids, group, merge_target } => {
                    let Some(all_ids) = ids.as_array_mut() else { continue; };
                    let indexed: HashSet<_> = all_ids.iter().filter_map(Value::as_str).collect();
                    let extra: Vec<_> = snapshot_group_ids(&snapshot, &group).filter(|id| !indexed.contains(id)).collect();
                    all_ids.extend(extra.iter().map(|id| json!(id)));
                    if delete_group(db, &ids, &group)? {
                        prune_images = true;
                        if let Some(target) = merge_target {
                            unindexed.extend(extra.into_iter().map(|id| ProjectPlacement {
                                id: id.to_owned(), space: None, group: PlacementGroup::Set(Some(target.clone())),
                            }));
                        }
                    }
                }
                ProjectWrite::SessionsPlace { mut placements, positions } => {
                    unindexed.append(&mut placements);
                    save_placements(&unindexed, &positions.unwrap_or_default())?;
                    unindexed.clear();
                }
                ProjectWrite::ProjectsConvertLayout { conversion } => {
                    let tx = rusqlite::Transaction::new_unchecked(db, TransactionBehavior::Immediate)?;
                    convert_project_layout(&tx, &conversion)?;
                    tx.commit()?;
                    if let Some(to) = &conversion.rename {
                        scope_renames.push(("workspace", trim(&conversion.name).to_owned(), trim(to).to_owned()));
                        prune_images = true;
                    }
                }
            }
        }
        save_placements(&unindexed, &[])?;
        let index = listed(db, indexing)?;
        let mut snapshots = snapshots.lock().unwrap();
        let id = snapshots.insert(snapshot.clone())?;
        snapshots.images.extend(images);
        Ok(ProjectChange { id, index, prune_images, scope_renames })
    })();
    // The write helpers own their transactions, so roll back the whole job from its snapshot.
    result.map_err(|error| match restore_projects(db, &snapshot) {
        Ok(()) => error,
        Err(restore) => format!("{error}; Projects restore failed: {restore}").into(),
    })
}

#[tauri::command]
pub async fn projects_meta_set(app: AppHandle, kind: String, name: String, description: String, folder: Option<String>, position: Option<i64>) -> std::result::Result<(), String> {
    project_job(&app, true, move |db| save_project_meta(db, &kind, &name, &description, folder.as_deref(), position)).await
}

#[tauri::command]
pub async fn projects_change(app: AppHandle, writes: Vec<ProjectWrite>) -> std::result::Result<String, String> {
    let publish_to = app.clone();
    let (id, scope_renames) = project_job(&app, false, move |db| {
        let index = publish_to.state::<Index>();
        let indexing = index.get("indexing") == true;
        let dir = writes.iter().any(|write| matches!(write, ProjectWrite::SidebarIconSet { .. }))
            .then(|| sidebar_image_dir(&publish_to)).transpose()?;
        let change = change_projects(db, dir.as_deref(), &index.project_snapshots, writes, indexing)?;
        if change.prune_images { prune_sidebar_images(&publish_to, db); }
        publish(&publish_to, change.index);
        Ok((change.id, change.scope_renames))
    }).await?;
    // Account settings live outside SQLite. Keep their lock off the index thread.
    if !scope_renames.is_empty() {
        let accounts = app.state::<Mutex<crate::accounts::Accounts>>();
        let mut accounts = accounts.lock().unwrap();
        for (kind, from, to) in scope_renames {
            if let Err(error) = accounts.rename_mcp_scope(kind, &from, &to)
                .and_then(|()| crate::accounts::publish(&app, &mut accounts)) {
                crate::debug_log!("index", "MCP scope rename failed after project change: {error}");
            }
        }
    }
    Ok(id)
}

#[tauri::command]
pub async fn projects_restore(app: AppHandle, id: String) -> std::result::Result<(), String> {
    // Undo must wait behind queued writes.
    let restore_from = app.clone();
    wait_project_job(&app, true, None, move |db| {
        let index = restore_from.state::<Index>();
        let snapshot = index.project_snapshots.lock().unwrap().get(&id)?;
        restore_projects(db, &snapshot)
    }).await
}

#[tauri::command]
pub fn sessions_set_archived(app: AppHandle, index: State<Index>, ids: Value, archived: bool) {
    if archived && valid_ids(&ids) {
        let wanted: HashSet<&str> = ids.as_array().unwrap().iter().filter_map(Value::as_str).collect();
        let files: Vec<String> = index.state.lock().unwrap()["sessions"].as_array().into_iter().flatten()
            .filter(|s| s["id"].as_str().is_some_and(|id| wanted.contains(id))).filter_map(|s| s["file"].as_str().map(str::to_owned)).collect();
        if let Some(home) = std::env::var_os("USERPROFILE").map(PathBuf::from) {
            let app = app.clone();
            thread::spawn(move || archive::copy_all(&app, &home, &files, archive::IDLE));
        }
    }
    index.run(move |db, _| save_archived(db, &ids, archived));
}

#[tauri::command]
pub fn sessions_link(index: State<Index>, id: String, parent_id: Option<String>) {
    index.run(move |db, last_link| save_link(db, &id, parent_id.as_deref(), last_link));
}

#[tauri::command]
pub fn sessions_undo_link(index: State<Index>) {
    index.run(|db, last_link| undo_last_link(db, last_link).map(|_| true));
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Write;

    fn hashed(sessions: &[(&str, u64)]) -> Vec<(String, u64)> {
        sessions.iter().map(|&(id, hash)| (id.to_owned(), hash)).collect()
    }

    fn check_delta(old: &[(String, u64)], new: &[(String, u64)]) -> (Vec<String>, Vec<usize>) {
        let (removed, changed) = session_delta(old, new);
        let mut rebuilt: Vec<_> = old.iter()
            .filter(|(id, _)| !removed.contains(&id.as_str()) && !changed.iter().any(|&at| new[at].0 == *id))
            .cloned().collect();
        for &at in &changed {
            rebuilt.insert(at, new[at].clone());
        }
        assert_eq!(rebuilt, new, "from {old:?}");
        (removed.into_iter().map(str::to_owned).collect(), changed)
    }

    #[test]
    fn session_delta_marks_only_what_differs() {
        let old = hashed(&[("a", 1), ("b", 1), ("c", 1)]);
        let delta = |new: &[(&str, u64)]| check_delta(&old, &hashed(new));
        let none: Vec<String> = Vec::new();
        assert_eq!(delta(&[("a", 1), ("b", 1), ("c", 1)]), (none.clone(), vec![]));
        assert_eq!(delta(&[("a", 1), ("b", 2), ("c", 1)]), (none.clone(), vec![1]));
        assert_eq!(delta(&[("c", 1), ("a", 1), ("b", 1)]), (none.clone(), vec![0]));
        assert_eq!(delta(&[("d", 1), ("a", 1), ("b", 1), ("c", 1)]), (none.clone(), vec![0]));
        assert_eq!(delta(&[("a", 1), ("c", 1)]), (vec!["b".to_owned()], vec![]));
        assert_eq!(delta(&[("b", 1), ("a", 1), ("c", 1)]), (none, vec![0]));
    }

    #[test]
    fn session_delta_rebuilds_every_small_list() {
        fn lists(ids: &[&str], hashes: u64) -> Vec<Vec<(String, u64)>> {
            let mut all = vec![Vec::new()];
            let mut at = 0;
            while at < all.len() {
                for id in ids {
                    if all[at].iter().any(|(used, _)| used == id) {
                        continue;
                    }
                    for hash in 0..hashes {
                        let mut list = all[at].clone();
                        list.push((id.to_string(), hash));
                        all.push(list);
                    }
                }
                at += 1;
            }
            all
        }
        let ids = ["a", "b", "c", "d"];
        let next = lists(&ids, 2);
        for old in lists(&ids, 1) {
            for new in &next {
                check_delta(&old, new);
            }
        }
    }

    #[test]
    fn sessions_are_sent_as_a_delta_only_over_the_last_list() {
        let index = Index::default();
        let send = |base, title: &str| {
            let mut snapshot = json!({ "sessions": [{ "id": "a", "title": title }, { "id": "b" }] });
            index.send_sessions(&mut snapshot, base);
            snapshot
        };
        assert_eq!(send(None, "one")["rev"], 1);
        assert_eq!(send(Some(1), "one"), json!({ "rev": 2, "delta": { "removed": [], "changed": [] } }));
        assert_eq!(send(Some(2), "two")["delta"]["changed"], json!([[0, { "id": "a", "title": "two" }]]));
        let stale = send(Some(2), "two");
        assert!(stale["delta"].is_null() && stale["sessions"].is_array());
        assert_eq!(stale["rev"], 4);
    }

    struct TempDir(PathBuf);
    impl TempDir {
        fn new() -> Self {
            loop {
                let stamp = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap().as_nanos();
                let path = std::env::temp_dir().join(format!("deck-index-{}-{stamp}", std::process::id()));
                match fs::create_dir(&path) {
                    Ok(()) => return Self(path),
                    Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => continue,
                    Err(e) => panic!("{e}"),
                }
            }
        }
    }
    impl Drop for TempDir {
        fn drop(&mut self) {
            let resolved = self.0.canonicalize().unwrap();
            assert_eq!(resolved.parent().unwrap(), std::env::temp_dir().canonicalize().unwrap());
            fs::remove_dir_all(resolved).unwrap();
        }
    }

    struct Fixture { db: Connection, dir: TempDir, cwd: String }
    fn id(n: impl std::fmt::Display) -> String { format!("00000000-0000-4000-8000-00000000000{n}") }
    fn line(record: Value) -> String { format!("{record}\n") }

    #[test]
    fn folder_moves_resolve_longest_prefix_and_chains_without_loops() {
        let dir = TempDir::new();
        let (a, b, c, specific) = (dir.0.join("Alpha"), dir.0.join("Beta"), dir.0.join("Gamma"), dir.0.join("Specific"));
        let mut moves = FolderMoves::default();
        let mut map = |from: &Path, to: &Path| { moves.insert(move_key(&from.to_string_lossy()), to.to_owned()); };
        map(&a, &b);
        map(&b, &c);
        map(&a.join("tools"), &specific);
        assert_eq!(moves.resolve(&a), Some(c.clone()));
        assert_eq!(moves.resolve(&a.join("src")), Some(c.join("src")));
        assert_eq!(moves.resolve(&a.join("tools/api")), Some(specific.join("api")));
        let neighbor = a.with_file_name("Alphabet");
        assert_eq!(moves.resolve(&neighbor), Some(neighbor));
        #[cfg(windows)]
        assert_eq!(moves.resolve(&a.with_file_name("aLPHA").join("TOOLS/api")), Some(specific.join("api")));

        // Later moves never revisit earlier ones, so a back-and-forth sequence ends instead of looping.
        moves.insert(move_key(&c.to_string_lossy()), a.clone());
        assert_eq!(moves.resolve(&a), Some(a.clone()));
        assert_eq!(moves.resolve(&c), Some(a.clone()));
        moves.insert(move_key(&a.to_string_lossy()), a.join("nested"));
        assert_eq!(moves.resolve(&a), Some(a.join("nested")));
    }

    #[test]
    fn folder_moves_apply_in_recorded_order() {
        let dir = TempDir::new();
        let (a, b) = (dir.0.join("Alpha"), dir.0.join("Beta"));
        let mut moves = FolderMoves::default();
        moves.insert(move_key(&a.to_string_lossy()), b.clone());
        moves.insert(move_key(&b.to_string_lossy()), a.join("x"));
        assert_eq!(moves.resolve(&a), Some(a.join("x")));
        assert_eq!(moves.resolve(&a.join("src")), Some(a.join("x/src")));
        assert_eq!(moves.resolve(&b), Some(a.join("x")));
        assert_eq!(moves.resolve(&b.join("src")), Some(a.join("x/src")));
    }

    #[test]
    fn folder_move_journal_skips_a_failing_line() {
        let f = Fixture::new();
        let journal = f.dir.0.join("moves.jsonl");
        let at = "2026-12-15T00:00:00Z";
        let bad = line(json!({"from": f.dir.0.join("bad"), "to": f.dir.0.join("b"), "at": at}));
        let good = line(json!({"from": f.dir.0.join("a"), "to": f.dir.0.join("c"), "at": at}));
        fs::write(&journal, bad.clone() + &good).unwrap();
        f.db.execute_batch("CREATE TRIGGER reject BEFORE INSERT ON folder_moves WHEN NEW.old LIKE '%bad%' BEGIN SELECT RAISE(ABORT, 'rejected'); END;").unwrap();
        assert!(ingest_folder_moves(&f.db, &[], &journal).unwrap());
        assert_eq!(f.db.query_row("SELECT offset FROM folder_moves_offset", [], |row| row.get::<_, i64>(0)).unwrap(), (bad.len() + good.len()) as i64);
        let moves = FolderMoves::load(&f.db).unwrap();
        assert_eq!(moves.resolve(&f.dir.0.join("bad")), Some(f.dir.0.join("bad")));
        assert_eq!(moves.resolve(&f.dir.0.join("a")), Some(f.dir.0.join("c")));
    }

    #[test]
    fn deck_move_records_even_when_the_journal_cannot_be_ingested() {
        let f = Fixture::new();
        // A directory in place of the journal file cannot be read as one.
        let journal = f.dir.0.join("moves.jsonl");
        fs::create_dir(&journal).unwrap();
        assert!(ingest_folder_moves(&f.db, &[], &journal).is_err());
        assert!(!ingest_pending_moves(&f.db, &[], &journal));
        let (_, recorded) = save_moved_folders(&f.db, false, &[], f.dir.0.join("a"), f.dir.0.join("b"), &[], false).unwrap();
        assert!(recorded);
        assert_eq!(FolderMoves::load(&f.db).unwrap().resolve(&f.dir.0.join("a")), Some(f.dir.0.join("b")));
    }

    fn folder_move_owners(f: &Fixture, from: &Path, to: &Path) -> Vec<crate::projects_move::OwnerMove> {
        save_project_meta(&f.db, "workspace", "App", "Workspace notes", None, Some(3)).unwrap();
        save_project_meta(&f.db, "group", "Team", "Group notes", from.to_str(), Some(7)).unwrap();
        save_project_meta(&f.db, "workspace", "Chats", "", None, Some(9)).unwrap();
        serde_json::from_value(json!([
            {"id": "workspace:chats", "kind": "workspace", "name": "Chats", "previous": null, "folder": null, "path": to, "how": "inherited"},
            {"id": "workspace:app", "kind": "workspace", "name": "App", "previous": null, "folder": to, "path": to, "how": "default"},
            {"id": "group:team", "kind": "group", "name": "Team", "previous": from, "folder": to, "path": to, "how": "same"},
            {"id": "group:deleted", "kind": "group", "name": "Deleted", "previous": from, "folder": to, "path": to, "how": "same"},
            {"id": "group:mismatch", "kind": "group", "name": "Team", "previous": null, "folder": "C:/wrong", "path": to, "how": "same"}
        ])).unwrap()
    }

    #[test]
    fn folder_move_saves_the_record_and_all_owners_in_one_publication_and_restores_previous() {
        let f = Fixture::new();
        let from = f.dir.0.join("old");
        let to = f.dir.0.join("new");
        let owners = folder_move_owners(&f, &from, &to);
        let index = Index::default();
        let (jobs, inbox) = mpsc::channel();
        *index.jobs.lock().unwrap() = Some(jobs);
        let (publish, snapshots) = mpsc::channel();
        let (source, target, moved) = (from.clone(), to.clone(), owners.clone());
        let wait = queue_job(&index, move |db| {
            let (next, recorded) = save_moved_folders(db, false, &[], source, target, &moved, false)?;
            assert!(recorded);
            publish.send(next).unwrap();
            Ok(())
        });
        serve_jobs(&f.db, &inbox, &mut VecDeque::new(), &mut None, |_| panic!("Unexpected second publication"));
        wait(JOB_START).unwrap();
        let meta = &snapshots.try_recv().unwrap()["projectMeta"];
        assert_eq!(snapshots.try_iter().count(), 0);
        assert_eq!(meta["workspace"]["App"], json!({"description": "Workspace notes", "folder": to, "position": 3}));
        assert_eq!(meta["group"]["Team"], json!({"description": "Group notes", "folder": to, "position": 7}));
        assert!(meta["workspace"]["Chats"]["folder"].is_null());
        assert!(meta["group"]["Deleted"].is_null());
        assert_eq!(FolderMoves::load(&f.db).unwrap().resolve(&from), Some(to.clone()));

        // Editing metadata between the move and undo must survive restoring just the folder.
        f.db.execute("UPDATE project_meta SET description = 'Updated notes' WHERE name = 'App'", []).unwrap();
        let (next, recorded) = save_moved_folders(&f.db, false, &[], to.clone(), from.clone(), &owners, true).unwrap();
        assert!(recorded);
        assert_eq!(next["projectMeta"]["workspace"]["App"], json!({"description": "Updated notes", "folder": null, "position": 3}));
        assert_eq!(next["projectMeta"]["group"]["Team"], json!({"description": "Group notes", "folder": from, "position": 7}));
        assert!(next["projectMeta"]["workspace"]["Chats"]["folder"].is_null());
        assert!(next["projectMeta"]["group"]["Deleted"].is_null());
        assert_eq!(FolderMoves::load(&f.db).unwrap().resolve(&to), Some(from));
    }

    #[test]
    fn folder_move_save_rolls_back_if_an_owner_or_the_record_fails() {
        let f = Fixture::new();
        let from = f.dir.0.join("old");
        let to = f.dir.0.join("new");
        let owners = folder_move_owners(&f, &from, &to);
        let before = snapshot_projects(&f.db).unwrap();
        for trigger in [
            "BEFORE UPDATE ON project_meta WHEN NEW.name = 'Team'",
            "BEFORE INSERT ON folder_moves",
        ] {
            f.db.execute_batch(&format!("CREATE TEMP TRIGGER fail_folder_move {trigger}
                BEGIN SELECT RAISE(ABORT, 'save failed'); END;")).unwrap();
            let error = save_moved_folders(&f.db, false, &[], from.clone(), to.clone(), &owners, false).unwrap_err();
            assert_eq!(error.to_string(), "save failed");
            assert_eq!(snapshot_projects(&f.db).unwrap(), before);
            assert!(FolderMoves::load(&f.db).unwrap().0.is_empty());
            f.db.execute("DROP TRIGGER fail_folder_move", []).unwrap();
        }
    }

    #[test]
    fn folder_move_journal_consumes_each_complete_line_once() {
        let f = Fixture::new();
        let journal = f.dir.0.join("moves.jsonl");
        let first = line(json!({"from": f.dir.0.join("a"), "to": f.dir.0.join("b"), "at": "2026-12-14T00:00:00Z"}));
        let second = line(json!({"from": f.dir.0.join("b"), "to": f.dir.0.join("c"), "at": "2026-12-15T00:00:00Z"}));
        let end = second.len() - 1;
        fs::write(&journal, first.clone() + &second[..end]).unwrap();
        f.db.execute_batch("CREATE TABLE move_writes (n INTEGER);
            CREATE TRIGGER count_move AFTER INSERT ON folder_moves BEGIN INSERT INTO move_writes VALUES (1); END;").unwrap();
        assert!(ingest_folder_moves(&f.db, &[], &journal).unwrap());
        let offset = || f.db.query_row("SELECT offset FROM folder_moves_offset", [], |row| row.get::<_, i64>(0)).unwrap();
        assert_eq!(offset(), first.len() as i64);
        assert!(!ingest_folder_moves(&f.db, &[], &journal).unwrap());
        fs::OpenOptions::new().append(true).open(&journal).unwrap().write_all(&second.as_bytes()[end..]).unwrap();
        let reopened = open_index(f.dir.0.join("nested/deck.db").to_str().unwrap()).unwrap();
        assert!(ingest_folder_moves(&reopened, &[], &journal).unwrap());
        assert!(!ingest_folder_moves(&reopened, &[], &journal).unwrap());
        assert_eq!(offset(), (first.len() + second.len()) as i64);
        assert_eq!(f.db.query_row("SELECT COUNT(*) FROM move_writes", [], |row| row.get::<_, u32>(0)).unwrap(), 2);
        assert_eq!(FolderMoves::load(&reopened).unwrap().resolve(&f.dir.0.join("a")), Some(f.dir.0.join("c")));
    }

    #[test]
    fn folder_move_merges_live_and_archive_slugs_without_overwriting() {
        let f = Fixture::new();
        let home = &f.dir.0;
        let projects = home.join(".claude/projects");
        let archived = archive::mirror(home, &projects).unwrap();
        let (old, new) = (home.join("old"), home.join("new"));
        let (old_slug, new_slug) = (projects.join(project_slug(&old)), projects.join(project_slug(&new)));
        let old_sub = old.join("client-ui/src");
        let new_sub = new.join("client-ui/src");
        let (source, target) = (projects.join(project_slug(&old_sub)), projects.join(project_slug(&new_sub)));
        let (old_memory, new_memory) = (old.join("work/sub"), new.join("work/sub"));
        let memory = projects.join(project_slug(&old_memory));
        let neighbor = old.with_file_name("old-sibling");
        let neighbor_slug = projects.join(project_slug(&neighbor));
        for dir in [&old_slug, &new_slug, &source, &neighbor_slug, &new_memory, &memory] { fs::create_dir_all(dir).unwrap(); }
        fs::write(memory.join("notes.md"), "remember").unwrap();
        fs::write(old_slug.join("conflict.txt"), "original").unwrap();
        fs::write(new_slug.join("conflict.txt"), "keep").unwrap();
        fs::create_dir_all(old_slug.join("metadata/nested")).unwrap();
        fs::create_dir_all(new_slug.join("metadata")).unwrap();
        fs::write(old_slug.join("metadata/nested/notes.txt"), "notes").unwrap();
        let body = |cwd| f.user_extra("move chat", "2026-12-15T00:00:00Z", json!({"cwd": cwd}));
        let file = source.join(format!("{}.jsonl", id(1)));
        fs::write(&file, body(&old_sub)).unwrap();
        // The neighbor has the same slug prefix but its cwd is outside the moved project.
        let untouched = neighbor_slug.join(format!("{}.jsonl", id(2)));
        fs::write(&untouched, body(&neighbor)).unwrap();
        let stored = old_slug.join(format!("{}.jsonl", id(3)));
        fs::write(&stored, body(&old)).unwrap();
        archive::copy(home, &stored, archive::IDLE).unwrap();
        let copy = archive::copy_path(home, &stored).unwrap();
        fs::remove_file(&stored).unwrap();
        sync_file(&f.db, copy.to_str().unwrap(), None).unwrap();
        let roots = [projects.clone(), archived];
        let tx = f.db.unchecked_transaction().unwrap();
        let movement = FolderMove { from: old.clone(), to: new.clone(), at: "2026-12-15T00:00:00Z".into() };
        assert!(apply_folder_move(&tx, &roots, movement.validate().unwrap()).unwrap());
        tx.commit().unwrap();
        assert_eq!(fs::read_to_string(new_slug.join("conflict.txt")).unwrap(), "keep");
        assert_eq!(fs::read_to_string(old_slug.join("conflict.txt")).unwrap(), "original");
        assert_eq!(fs::read_to_string(new_slug.join("metadata/nested/notes.txt")).unwrap(), "notes");
        assert!(untouched.is_file());
        assert!(!source.exists());
        assert!(!memory.exists());
        assert_eq!(fs::read_to_string(projects.join(project_slug(&new_memory)).join("notes.md")).unwrap(), "remember");
        let moved = target.join(file.file_name().unwrap());
        assert_eq!(fs::read_to_string(&moved).unwrap(), body(&old_sub));
        let new_copy = archive::copy_path(home, &new_slug.join(stored.file_name().unwrap())).unwrap();
        assert!(new_copy.is_file());
        assert!(!copy.exists());
        assert_eq!(f.row(3)["file"], json!(new_copy));
        let names = roots.map(|root| root.to_string_lossy().into_owned());
        scan(&f.db, &names, |_, _| {}).unwrap();
        assert_eq!(f.row(1)["file"], json!(moved));
        assert_eq!(f.row(1)["cwd"], json!(normalized_folder(&new_sub)));
        assert_eq!(f.row(3)["cwd"], json!(new));
    }

    #[test]
    fn list_index_reports_existing_mapped_folder() {
        let f = Fixture::new();
        let old = f.dir.0.join("missing");
        f.write(1, &f.user_extra("moved chat", "2026-12-15T00:00:00Z", json!({"cwd": old})));
        f.sync(1);
        f.db.execute("INSERT INTO folder_moves VALUES (?, ?, ?)", params![move_key(old.to_str().unwrap()), f.cwd, "2026-12-15T00:00:00Z"]).unwrap();
        let session = f.session(1);
        assert_eq!(session["cwd"], json!(f.cwd));
        assert_eq!(session["missing"], false);
        assert!(!old.exists());
    }

    impl Fixture {
        fn new() -> Self {
            let dir = TempDir::new();
            fs::create_dir_all(dir.0.join("projects/p")).unwrap();
            let db = open_index(dir.0.join("nested/deck.db").to_str().unwrap()).unwrap();
            let cwd = std::env::home_dir().unwrap().to_string_lossy().into_owned();
            Self { db, dir, cwd }
        }
        fn file(&self, n: impl std::fmt::Display) -> String {
            self.dir.0.join("projects/p").join(format!("{}.jsonl", id(n))).to_string_lossy().into_owned()
        }
        fn user(&self, content: &str, timestamp: &str) -> String { self.user_extra(content, timestamp, json!({})) }
        fn user_extra(&self, content: &str, timestamp: &str, extra: Value) -> String {
            let mut record = json!({"type": "user", "cwd": self.cwd, "entrypoint": "cli", "timestamp": timestamp, "message": {"content": content}});
            record.as_object_mut().unwrap().extend(extra.as_object().unwrap().clone());
            line(record)
        }
        fn write(&self, n: impl std::fmt::Display, body: &str) { fs::write(self.file(n), body).unwrap(); }
        fn append(&self, n: impl std::fmt::Display, body: &str) {
            fs::OpenOptions::new().append(true).open(self.file(n)).unwrap().write_all(body.as_bytes()).unwrap();
        }
        fn sync(&self, n: impl std::fmt::Display) -> bool { sync_file(&self.db, &self.file(n), None).unwrap() }
        fn row(&self, n: impl std::fmt::Display) -> Value {
            all(&self.db, "SELECT * FROM sessions WHERE id = ?", [id(n)]).unwrap().pop().unwrap_or(Value::Null)
        }
        fn index(&self) -> Value { list_index(&self.db).unwrap() }
        fn session(&self, n: impl std::fmt::Display) -> Value {
            list_sessions(&self.db).unwrap().into_iter().find(|s| s["id"] == id(&n)).unwrap()
        }
        fn listed(&self) -> Vec<Value> { list_sessions(&self.db).unwrap().iter().map(|s| s["id"].clone()).collect() }
        fn scan(&self) {
            scan(&self.db, &[self.dir.0.join("projects").to_string_lossy().into_owned()], |_, _| {}).unwrap();
        }
        fn partial(&self) {
            save_group(&self.db, &id(1), Some(" Manual ")).unwrap();
            self.write(1, &(self.user("first nai\u{308}ve prompt", "2026-01-01T00:00:00Z") + "{\"type\":\"user\",\"cwd\""));
            self.sync(1);
        }
        fn finish_line(&self) {
            self.append(1, &(":\"x\"}\nnot json\nnull\n".to_owned() + &line(json!({"type": "something-new", "sessionId": id(1)}))
                + &self.user("second", "2026-01-02T00:00:00Z")));
            self.sync(1);
        }
        fn complete(&self) { self.partial(); self.finish_line(); }
        fn short(&self) {
            self.complete();
            self.write(1, &self.user("short", "2026-02-01T00:00:00Z"));
            self.sync(1);
        }
        fn filtered(&self) {
            self.short();
            self.write(2, &(self.user_extra("x", "2026-03-01T00:00:00Z", json!({"toolUseResult": {}}))
                + &self.user_extra("y", "2026-03-01T00:00:00Z", json!({"isMeta": true}))
                + &self.user_extra("z", "2026-03-01T00:00:00Z", json!({"isSidechain": true}))));
            self.write(3, &self.user_extra("sdk", "2026-03-02T00:00:00Z", json!({"entrypoint": "sdk-cli"})));
            self.write(4, &self.user_extra("gone", "2026-03-03T00:00:00Z", json!({"cwd": self.dir.0.join("missing")})));
            self.write(5, &self.user_extra("temp", "2026-03-04T00:00:00Z", json!({"cwd": self.dir.0})));
            self.write(6, &(self.user("recent", "2026-03-05T00:00:00Z") + &line(json!({"type": "relocated", "relocatedCwd": Path::new(&self.cwd).parent().unwrap()}))));
            self.scan();
        }
        fn seed_handoff(&self) {
            self.write(9, &(self.user("seed", "2026-03-31T00:00:00Z") + &line(json!({"type": "assistant", "timestamp": "2026-04-01T00:00:00Z",
                "message": {"content": [{"type": "text", "text": format!("Picking up:\n{HAND}")}]}}))));
            self.sync(9);
        }
        fn continuations(&self) {
            self.write(10, &(self.user(HAND, "2026-04-02T00:00:00Z") + &self.user("go on 10", "2026-04-03T00:00:00.000Z")));
            self.write(11, &(self.user(HAND, "2026-04-04T00:00:00Z") + &self.user("go on 11", "2026-04-05T00:00:00.000Z")));
            self.sync(10);
            self.sync(11);
        }
        fn joined(&self) { self.seed_handoff(); self.continuations(); }
    }

    const HAND: &str = "Goal: Fix the deck\nDone: built\nPending: reviewed";

    #[test]
    fn deck_sessions_are_boolean_and_survive_scans() {
        let f = Fixture::new();
        f.short();
        assert_eq!(f.session(1)["deck"], false);
        save_deck_sessions(&f.db, &[id(1)]).unwrap();
        f.scan();
        assert_eq!(f.session(1)["deck"], true);
        fs::remove_file(f.file(1)).unwrap();
        f.scan();
        f.write(1, &f.user("restored", "2026-02-01T00:00:00Z"));
        f.scan();
        assert_eq!(f.session(1)["deck"], true);
        assert!(listed(&f.db, false).unwrap()["progress"].is_null());
    }

    #[test]
    fn mark_deck_sessions_imports_two_ids() {
        let f = Fixture::new();
        f.write(1, &f.user("first", "2026-02-01T00:00:00Z"));
        f.write(2, &f.user("second", "2026-02-02T00:00:00Z"));
        f.scan();
        assert_eq!(f.session(1)["deck"], false);
        assert_eq!(f.session(2)["deck"], false);
        save_deck_sessions(&f.db, &[id(1), id(2)]).unwrap();
        save_deck_sessions(&f.db, &[id(1), id(2)]).unwrap();
        assert_eq!(f.session(1)["deck"], true);
        assert_eq!(f.session(2)["deck"], true);
        assert_eq!(f.db.query_row("SELECT count(*) FROM deck_sessions", [], |r| r.get::<_, i64>(0)).unwrap(), 2);
        f.db.execute_batch("CREATE TRIGGER reject_deck_session BEFORE INSERT ON deck_sessions WHEN NEW.id = 'reject' BEGIN SELECT RAISE(ABORT, 'rejected'); END").unwrap();
        assert!(save_deck_sessions(&f.db, &[id(3), "reject".into()]).is_err());
        assert_eq!(f.db.query_row("SELECT count(*) FROM deck_sessions", [], |r| r.get::<_, i64>(0)).unwrap(), 2);
    }

    #[test]
    fn read_beside_other_instance_lock() {
        let dir = TempDir::new();
        let file = dir.0.join("deck.db");
        let (db, other) = (open_index(file.to_str().unwrap()).unwrap(), open_index(file.to_str().unwrap()).unwrap());
        other.execute_batch("BEGIN EXCLUSIVE").unwrap();
        assert_eq!(db.query_row("SELECT count(*) FROM sessions", [], |r| r.get::<_, i64>(0)).unwrap(), 0);
        other.execute_batch("ROLLBACK").unwrap();
    }

    // A scan or job reads before it writes; a commit from another connection in between must wait, not fail as locked.
    #[test]
    fn read_then_write_beside_other_writer() {
        let dir = TempDir::new();
        let file = dir.0.join("deck.db").to_string_lossy().into_owned();
        open_index(&file).unwrap().execute_batch("DROP TABLE group_parent; DROP TABLE project_meta; PRAGMA user_version = 8").unwrap();
        let db = open_index(&file).unwrap();
        let tx = db.unchecked_transaction().unwrap();
        tx.query_row("SELECT count(*) FROM sessions", [], |r| r.get::<_, i64>(0)).unwrap();
        let (done, finished) = mpsc::channel();
        let path = file.clone();
        let other = thread::spawn(move || {
            let other = open_index(&path).unwrap();
            let saved = save_deck_sessions(&other, &[id(2)]).map_err(|e| e.to_string());
            done.send(()).unwrap();
            saved
        });
        // Returns early only if the other connection committed inside this transaction, the case that used to fail.
        let _ = finished.recv_timeout(Duration::from_millis(500));
        let reader = Connection::open_with_flags(&file, rusqlite::OpenFlags::SQLITE_OPEN_READ_ONLY).unwrap();
        reader.busy_timeout(Duration::ZERO).unwrap();
        reader.query_row("SELECT count(*) FROM sessions", [], |r| r.get::<_, i64>(0)).unwrap();
        tx.execute("INSERT INTO deck_sessions (id) VALUES ('scan')", []).unwrap();
        tx.commit().unwrap();
        other.join().unwrap().unwrap();
        assert_eq!(db.query_row("SELECT count(*) FROM deck_sessions", [], |r| r.get::<_, i64>(0)).unwrap(), 2);
    }

    #[test]
    fn retry_while_other_instance_locks() {
        let dir = TempDir::new();
        let file = dir.0.join("deck.db");
        let (db, other) = (open_index(file.to_str().unwrap()).unwrap(), open_index(file.to_str().unwrap()).unwrap());
        db.busy_timeout(Duration::ZERO).unwrap();
        other.execute_batch("BEGIN EXCLUSIVE").unwrap();
        let mut waits = 0;
        until_free(|| Ok(db.execute_batch("DELETE FROM sessions")?), |_| {
            waits += 1;
            other.execute_batch("ROLLBACK").unwrap();
        }, Duration::ZERO).unwrap();
        assert_eq!(waits, 1);
        assert!(until_free(|| -> Result<()> { Err("broken".into()) }, |_| panic!("not busy"), Duration::ZERO).is_err());
    }

    // indexer.check.js:23-30: 4 assertions ported, 2 typed-input skips.
    #[test]
    fn group_before_transcript() {
        let f = Fixture::new();
        assert!(save_group(&f.db, &id(1), Some(" Manual ")).unwrap());
        assert_eq!(f.row(1), Value::Null);
        assert!(!save_group(&f.db, "not-a-uuid", Some("Deck")).unwrap());
        // Skipped indexer.check.js:27: numeric ID 1 cannot be passed to &str.
        // Skipped indexer.check.js:28: numeric name 1 cannot be passed to Option<&str>.
        let max_name = "\u{1f680}".repeat(250);
        assert!(save_group(&f.db, &id(1), Some(&max_name)).unwrap());
        assert!(!save_group(&f.db, &id(1), Some(&format!("{max_name}x"))).unwrap());
        assert_eq!(all(&f.db, "SELECT name FROM session_group WHERE session_id = ?", [id(1)]).unwrap()[0]["name"], max_name);
    }

    // indexer.check.js:31-38: 4 assertions ported.
    #[test]
    fn half_written_multibyte_prompt() {
        let f = Fixture::new();
        save_group(&f.db, &id(1), Some(" Manual ")).unwrap();
        f.write(1, &(f.user("first nai\u{308}ve prompt", "2026-01-01T00:00:00Z") + "{\"type\":\"user\",\"cwd\""));
        assert!(f.sync(1));
        assert_eq!(f.row(1)["turns"], 1);
        assert_eq!(f.row(1)["first_prompt"], "first nai\u{308}ve prompt");
        assert!(f.row(1)["offset"].as_u64().unwrap() < f.row(1)["size"].as_u64().unwrap());
    }

    // indexer.check.js:39-57: 13 assertions ported.
    #[test]
    fn completed_line_unknown_records_and_group_overrides() {
        let f = Fixture::new();
        f.partial();
        f.finish_line();
        assert_eq!(f.row(1)["turns"], 3);
        assert_eq!(f.row(1)["first_prompt"], "first nai\u{308}ve prompt");
        assert_eq!(f.row(1)["last_at"], "2026-01-02T00:00:00Z");
        assert_eq!(f.session(1)["userGroup"], "Manual");
        f.db.execute("INSERT INTO session_auto (session_id, topic) VALUES (?, 'Automatic')", [id(1)]).unwrap();
        assert_eq!(f.session(1)["topic"], "Manual");
        assert!(save_group(&f.db, &id(1), None).unwrap());
        assert_eq!(f.session(1)["userGroup"], Value::Null);
        assert_eq!(f.session(1)["topic"], Value::Null);
        assert_eq!(f.session(1)["noGroup"], true);
        assert!(save_group(&f.db, &id(1), Some("Manual")).unwrap());
        assert!(save_group(&f.db, &id(1), Some("  ")).unwrap());
        assert_eq!(f.session(1)["topic"], Value::Null);
        assert_eq!(f.session(1)["noGroup"], true);
    }

    // indexer.check.js:58-60: 1 assertions ported.
    #[test]
    fn same_size_skipped() {
        let f = Fixture::new();
        f.complete();
        assert!(!f.sync(1));
    }

    // indexer.check.js:61-65: 1 assertions ported.
    #[test]
    fn resume_records_do_not_bump_date() {
        let f = Fixture::new();
        f.complete();
        f.append(1, &(line(json!({"type": "mode", "mode": "x"})) + &line(json!({"type": "last-prompt", "timestamp": "2026-09-09T00:00:00Z"}))));
        f.sync(1);
        assert_eq!(f.row(1)["last_at"], "2026-01-02T00:00:00Z");
    }

    // indexer.check.js:66-73: 2 assertions ported.
    #[test]
    fn custom_title_beats_ai_and_last_custom_wins() {
        let f = Fixture::new();
        f.complete();
        f.append(1, &line(json!({"type": "ai-title", "aiTitle": "ai"})));
        f.sync(1);
        assert_eq!(f.session(1)["title"], "ai");
        f.append(1, &(line(json!({"type": "custom-title", "customTitle": "one"})) + &line(json!({"type": "custom-title", "customTitle": "two"}))));
        f.sync(1);
        assert_eq!(f.session(1)["title"], "two");
    }

    // indexer.check.js:74-80: 3 assertions ported.
    #[test]
    fn shrinking_file_restarts_index() {
        let f = Fixture::new();
        f.complete();
        f.append(1, &(line(json!({"type": "ai-title", "aiTitle": "ai"})) + &line(json!({"type": "custom-title", "customTitle": "one"}))
            + &line(json!({"type": "custom-title", "customTitle": "two"}))));
        f.sync(1);
        f.write(1, &f.user("short", "2026-02-01T00:00:00Z"));
        f.sync(1);
        assert_eq!(f.row(1)["turns"], 1);
        assert_eq!(f.row(1)["first_prompt"], "short");
        assert_eq!(f.row(1)["custom_title"], Value::Null);
    }

    // indexer.check.js:81-91: 3 assertions ported.
    #[test]
    fn listing_filters_turns_origins_and_folders() {
        let f = Fixture::new();
        f.filtered();
        assert_eq!(f.row(2)["turns"], 0);
        assert_eq!(f.listed(), vec![json!(id(6)), json!(id(1))]);
        assert_eq!(f.session(6)["cwd"], json!(Path::new(&f.cwd).parent().unwrap()));
    }

    // indexer.check.js:92-104: 8 assertions ported.
    #[test]
    fn scan_drops_missing_transcripts_and_prompt_titles() {
        let f = Fixture::new();
        f.filtered();
        assert!(save_group(&f.db, &id(6), Some("Kept")).unwrap());
        fs::remove_file(f.file(6)).unwrap();
        f.scan();
        assert_eq!(f.row(6), Value::Null);
        assert_eq!(all(&f.db, "SELECT name FROM session_group WHERE session_id = ?", [id(6)]).unwrap()[0]["name"], "Kept");
        assert_eq!(f.listed(), vec![json!(id(1))]);
        assert_eq!(prompt_title(&json!("<command-message>a</command-message>\n<command-name>/frugal</command-name>\n<command-args>code\nGoal: Move to the org\nDone:</command-args>")).as_deref(), Some("Move to the org"));
        assert_eq!(prompt_title(&json!("<command-name>/usage</command-name><command-args></command-args>")).as_deref(), Some("/usage"));
        assert_eq!(prompt_title(&json!([{"type": "image"}, {"type": "text", "text": "hello  world"}])).as_deref(), Some("hello world"));
        assert_eq!(prompt_title(&json!([{"type": "image"}])), None);
    }

    // indexer.check.js:105-131: 17 assertions ported, 1 typed-input skips.
    #[test]
    fn organization_validation_defaults_and_persistence() {
        let f = Fixture::new();
        f.filtered();
        assert!(!save_organization(&f.db, "nope", &json!({"pinned": false, "space": "", "tags": []})).unwrap());
        // Skipped indexer.check.js:107: numeric ID 123 cannot be passed to &str.
        assert!(!save_organization(&f.db, &id(1), &json!({"pinned": "x", "space": "", "tags": []})).unwrap());
        assert!(!save_organization(&f.db, &id(1), &json!({"pinned": true, "space": "", "tags": "a"})).unwrap());
        assert!(save_organization(&f.db, &id(1), &json!({"pinned": true, "space": " Work ", "tags": [" a ", "#a", "A", "b", ""]})).unwrap());
        let s = f.session(1);
        assert_eq!(s["pinned"], true);
        assert_eq!(s["space"], "Work");
        assert_eq!(s["tags"].as_array().unwrap().len(), 2);
        assert_eq!(s["tags"].as_array().unwrap().iter().filter(|t| t.as_str().unwrap().to_lowercase() == "a").count(), 1);
        assert!(s["tags"].as_array().unwrap().contains(&json!("b")));
        f.write(7, &f.user("no org", "2026-03-06T00:00:00Z"));
        f.sync(7);
        let unorg = f.session(7);
        assert_eq!(unorg["pinned"], false);
        assert_eq!(unorg["space"], Value::Null);
        assert_eq!(unorg["tags"], json!([]));
        assert!(save_organization(&f.db, &id(3), &json!({"pinned": false, "space": "work", "tags": []})).unwrap());
        assert_eq!(all(&f.db, "SELECT space FROM session_org WHERE session_id = ?", [id(3)]).unwrap()[0]["space"], "Work");
        f.append(1, &f.user("third", "2026-02-02T00:00:00Z"));
        f.sync(1);
        let s = f.session(1);
        assert_eq!(s["pinned"], true);
        assert_eq!(s["space"], "Work");
        assert_eq!(s["tags"].as_array().unwrap().len(), 2);
    }

    #[test]
    fn organizer_titles_preserve_topic_and_user_priority() {
        let f = Fixture::new();
        f.write(8, &f.user("original", "2026-03-07T00:00:00Z"));
        f.sync(8);
        assert_eq!(f.session(8)["topic"], Value::Null);
        f.db.execute("INSERT INTO session_auto (session_id, topic) VALUES (?, 'Other')", [id(8)]).unwrap();
        assert_eq!(f.session(8)["topic"], "Other");
        assert_eq!(f.session(8)["title"], "original");
        assert_eq!(f.session(8)["autoTitle"], Value::Null);
        f.db.execute("UPDATE session_auto SET title = 'Better title' WHERE session_id = ?", [id(8)]).unwrap();
        assert_eq!(f.session(8)["title"], "Better title");
        f.append(8, &line(json!({"type": "custom-title", "customTitle": "mine"})));
        f.sync(8);
        assert_eq!(f.session(8)["title"], "mine");
        assert_eq!(f.session(8)["topic"], "Other");
    }

    // indexer.check.js:153-180: 15 assertions ported.
    #[test]
    fn handoff_joins_share_chat_root() {
        let f = Fixture::new();
        f.seed_handoff();
        assert_eq!(f.row(9)["handoff_hash"], Value::Null);
        assert_eq!(f.row(9)["started_at"], "2026-03-31T00:00:00Z");
        assert_eq!(all(&f.db, "SELECT session_id, goal, at FROM session_handoffs", []).unwrap(),
            vec![json!({"session_id": id(9), "goal": "Fix the deck", "at": "2026-04-01T00:00:00Z"})]);
        f.continuations();
        assert_eq!(f.row(10)["handoff_hash"], f.row(11)["handoff_hash"]);
        assert_eq!(all(&f.db, "SELECT hash FROM session_handoffs", []).unwrap()[0]["hash"], f.row(10)["handoff_hash"]);
        assert_eq!(f.row(10)["started_at"], "2026-04-02T00:00:00Z");
        let links = chat_links(&f.db).unwrap();
        assert_eq!(links.parents.get(&id(10)), Some(&id(9)));
        assert_eq!(links.parents.get(&id(11)), Some(&id(9)));
        assert_eq!(links.ambiguous, vec![]);
        assert_eq!(f.session(10)["parentId"], id(9));
        assert_eq!(f.session(10)["chatId"], id(9));
        assert_eq!(f.session(11)["chatId"], id(9));
        assert_eq!(f.session(9)["parentId"], Value::Null);
        assert_eq!(f.session(9)["chatId"], id(9));
        assert_eq!(f.index()["modelJoins"], 0);
    }

    #[test]
    fn partial_index_preserves_joined_rows_and_placement() {
        let f = Fixture::new();
        f.joined();
        f.write(1, &f.user("unrelated", "2026-04-02T00:00:00Z"));
        f.sync(1);
        save_group(&f.db, &id(9), Some("Manual")).unwrap();
        save_workspace(&f.db, Some("Manual"), Some("Work")).unwrap();
        save_workspace_parent(&f.db, "Work", "Root").unwrap();
        assert!(save_archived(&f.db, &json!([id(9)]), true).unwrap());

        let full = f.index();
        let partial = list_index_for(&f.db, Some(&HashSet::from([id(10)]))).unwrap();
        let mut expected = full.clone();
        expected["sessions"] = sessions_matching(&full, &HashSet::from([id(9), id(10), id(11)]));
        assert_eq!(partial, expected);
        let index = Index::default();
        *index.early.lock().unwrap() = partial;
        assert_eq!(index.session(&id(10)), Some(f.session(10)));
        assert_eq!(index.archived_chat_ids(&id(9)), Some(json!([id(11), id(10), id(9)])));
        let (topic, space) = index.chat_place(&id(10));
        assert_eq!(index.workspaces_of(&space, topic.as_deref(), &f.cwd), ["Work", "Root"]);

        let mut published = full;
        published["cached"] = json!(true);
        published["sessions"] = json!([]);
        *index.state.lock().unwrap() = published;
        assert!(index.session(&id(10)).is_none());
    }

    #[test]
    fn sidebar_updates_coalesce_until_sending_and_keep_the_next_update() {
        let mut update = SidebarUpdate::default();
        assert!(update.request());
        assert!(!update.request());
        update = SidebarUpdate::Sending;
        assert!(!update.request());
        assert!(!update.request());
        assert!(!update.finish());
        update = SidebarUpdate::Sending;
        assert!(update.finish());
        assert!(update.request());
    }

    #[test]
    fn startup_imports_only_an_unambiguous_quoted_handoff() {
        let mut f = Fixture::new();
        let block = "Goal: Keep the chat together\nDone 11-04: Indexed the transcript\nPending 11-05, in order: Restore tabs\nNext step: Resume the chat";
        let reply = |body: &str, at: &str| line(json!({"type": "assistant", "timestamp": at, "message": {"content": body}}));
        let started = "2026-11-05T00:00:00Z";
        let sent = "2026-11-05T00:01:00Z";
        f.write(1, &(f.user("start", started) + &reply(&format!("Here is the handoff.\n{block}\nUsage: before"), sent)));
        f.write(2, &f.user(&format!("{block}\nUsage: after"), "2026-11-05T00:02:00Z"));
        f.write(3, &f.user(&block.replace("Restore tabs", "Different work"), "2026-11-05T00:03:00Z"));
        f.write(4, &(f.user("start", started) + &f.user(block, sent)));
        f.write(5, &(f.user("start", started) + &reply(block, "2026-11-05T00:04:00Z")));
        f.scan();
        f.db.execute_batch("ALTER TABLE sessions DROP COLUMN handoff_quote; ALTER TABLE sessions DROP COLUMN mtime;
            DELETE FROM session_handoffs WHERE hash LIKE 'quote:%'; PRAGMA user_version = 3;").unwrap();
        f.db = open_index(f.dir.0.join("nested/deck.db").to_str().unwrap()).unwrap();
        assert_eq!(f.session(2)["title"], "Keep the chat together");
        assert_eq!(session_parent(&f.db, &id(2)).unwrap(), None);
        f.scan();
        assert_eq!(session_parent(&f.db, &id(2)).unwrap(), Some(id(1)));
        assert_eq!(f.db.query_row("SELECT COUNT(*) FROM session_text WHERE session_id = ?", [id(2)], |r| r.get::<_, i64>(0)).unwrap(), 1);
        assert_eq!(f.session(2)["parentId"], id(1));
        assert_eq!(session_parent(&f.db, &id(3)).unwrap(), None);
        assert_eq!(session_parent(&f.db, &id(4)).unwrap(), None);
        f.append(4, &reply(block, sent));
        f.sync(4);
        assert_eq!(session_parent(&f.db, &id(2)).unwrap(), None);
        let links = chat_links(&f.db).unwrap();
        assert!(!links.parents.contains_key(&id(2)));
        assert!(links.ambiguous.iter().any(|(child, candidates)| child == &id(2) && candidates.len() == 2));
        let full = f.index();
        let partial = list_index_for(&f.db, Some(&HashSet::from([id(4)]))).unwrap();
        assert_eq!(partial["sessions"], sessions_matching(&full, &HashSet::from([id(1), id(2), id(4)])));
        assert_eq!(partial["ambiguous"], full["ambiguous"]);
        save_link(&f.db, &id(2), Some(&id(1)), &mut None).unwrap();
        assert_eq!(session_parent(&f.db, &id(2)).unwrap(), Some(id(1)));
    }

    #[test]
    fn namespaced_frugal_prompt_links_to_its_source() {
        let block = "Goal: Keep the chat together\nProject: deck\nDone: Indexed the transcript\nPending: Restore tabs\nKey context: none\nNext step: Resume the chat";
        let emitted = format!("Handing off.\n```\n/frugal\n{block}\nUsage: 160k (80%)\n```");
        let prompt = format!("<command-message>frugal:frugal</command-message>\n<command-name>/frugal:frugal</command-name>\n<command-args>{block}\nUsage: 160k (80%)\n```\n\nGo on.</command-args>");
        let quote = handoff_quote(&emitted, false);
        assert!(quote.is_some());
        assert_eq!(handoff_quote(&prompt, true), quote);
        assert_eq!(handoff_quote(&format!("/frugal:frugal\n{block}"), true), quote);
        assert_eq!(handoff_quote(&format!("/frugal\n{block}"), true), quote);
        assert_eq!(handoff_quote(&prompt.replace("frugal:frugal", "frugal"), true), quote);
        assert_eq!(handoff_quote(&prompt.replace("frugal:frugal", "other"), true), None);
        // The renamed plugin's command reads the same.
        let renamed = prompt.replace("frugal:frugal", "frugale:frugale");
        assert_eq!(handoff_quote(&renamed, true), quote);
        assert_eq!(handoff_quote(&prompt.replace("frugal:frugal", "frugale"), true), quote);
        assert_eq!(handoff_quote(&format!("/frugale:frugale\n{block}"), true), quote);
        assert_eq!(handoff_quote(&format!("/frugale\n{block}"), true), quote);
        let mut f = Fixture::new();
        let reply = line(json!({"type": "assistant", "timestamp": "2026-11-05T00:01:00Z", "message": {"content": emitted}}));
        f.write(1, &(f.user("start", "2026-11-05T00:00:00Z") + &reply));
        f.write(2, &f.user(&prompt, "2026-11-05T00:02:00Z"));
        f.write(3, &f.user(&prompt, "2026-11-05T00:03:00Z"));
        f.scan();
        assert_eq!(session_parent(&f.db, &id(2)).unwrap(), Some(id(1)));
        save_link(&f.db, &id(3), None, &mut None).unwrap();
        // A version 4 index stored no quote for these prompts.
        f.db.execute_batch("UPDATE sessions SET handoff_quote = NULL; PRAGMA user_version = 4").unwrap();
        f.db = open_index(f.dir.0.join("nested/deck.db").to_str().unwrap()).unwrap();
        assert_eq!(session_parent(&f.db, &id(2)).unwrap(), None);
        f.scan();
        assert_eq!(session_parent(&f.db, &id(2)).unwrap(), Some(id(1)));
        assert_eq!(f.session(2)["parentId"], id(1));
        assert_eq!(session_parent(&f.db, &id(3)).unwrap(), None);
        assert_eq!(all(&f.db, "SELECT origin FROM session_links WHERE session_id = ?", [id(3)]).unwrap()[0]["origin"], "user");
        assert_eq!(all(&f.db, "PRAGMA user_version", []).unwrap()[0]["user_version"], 10);
    }

    // indexer.check.js:181-186: 4 assertions ported.
    #[test]
    fn user_link_overrides_and_undo_restores_auto_join() {
        let f = Fixture::new();
        f.joined();
        let mut last = None;
        assert!(save_link(&f.db, &id(11), Some(&id(10)), &mut last).unwrap());
        assert_eq!(f.session(11)["parentId"], id(10));
        assert!(undo_last_link(&f.db, &mut last).unwrap());
        assert_eq!(f.session(11)["parentId"], id(9));
    }

    // indexer.check.js:187-192: 4 assertions ported.
    #[test]
    fn null_parent_separates_and_undo_restores_auto_join() {
        let f = Fixture::new();
        f.joined();
        let mut last = None;
        assert!(save_link(&f.db, &id(11), None, &mut last).unwrap());
        assert_eq!(f.session(11)["parentId"], Value::Null);
        assert!(undo_last_link(&f.db, &mut last).unwrap());
        assert_eq!(f.session(11)["parentId"], id(9));
    }

    // indexer.check.js:193-198: 4 assertions ported.
    #[test]
    fn cycles_and_self_links_rejected() {
        let f = Fixture::new();
        f.joined();
        let mut last = None;
        assert!(!save_link(&f.db, &id(9), Some(&id(11)), &mut last).unwrap());
        assert!(!save_link(&f.db, &id(9), Some(&id(9)), &mut last).unwrap());
        assert_eq!(all(&f.db, "SELECT COUNT(*) AS n FROM session_links WHERE session_id = ?", [id(9)]).unwrap()[0]["n"], 0);
        assert_eq!(f.session(11)["parentId"], id(9));
    }

    // indexer.check.js:199-209: 4 assertions ported.
    #[test]
    fn links_survive_file_restart() {
        let f = Fixture::new();
        f.joined();
        let mut last = None;
        f.write(12, &f.user("late chat", "2026-04-06T00:00:00Z"));
        f.sync(12);
        assert!(save_link(&f.db, &id(12), Some(&id(11)), &mut last).unwrap());
        f.write(12, &f.user("late again", "2026-04-07T00:00:00Z"));
        f.sync(12);
        let kept = all(&f.db, "SELECT parent_id, origin FROM session_links WHERE session_id = ?", [id(12)]).unwrap();
        assert_eq!(kept[0]["parent_id"], id(11));
        assert_eq!(kept[0]["origin"], "user");
        assert_eq!(f.session(12)["parentId"], id(11));
    }

    // indexer.check.js:210-337: 97 assertions ported.
    #[test]
    fn sidebar_icon_validation_and_lifecycle() {
        assert_eq!(validate_sidebar_image("png", &[0; 16]), Err("sidebar.icon.error.format"));
        assert_eq!(validate_sidebar_image("gif", &vec![0; SIDEBAR_IMAGE_LIMIT + 1]), Err("sidebar.icon.error.size"));
        assert_eq!(validate_sidebar_image("html", b"<svg/>"), Err("sidebar.icon.error.format"));
        assert_eq!(validate_sidebar_image("svg", b"<svg-foreign/>"), Err("sidebar.icon.error.format"));
        assert_eq!(validate_sidebar_image("svg", br#"<svg xmlns="http://www.w3.org/2000/svg"/>"#), Ok(()));
        let gif = STANDARD.decode("R0lGODlhAQABAIAAAAAAAP///yH5BAEAAAAALAAAAAABAAEAAAIBRAA7").unwrap();
        assert_eq!(validate_sidebar_image("gif", &gif), Ok(()));
        assert_eq!(validate_sidebar_image("gif", b"GIF89a"), Err("sidebar.icon.error.format"));
        assert_eq!(sidebar_image_ext("../other.svg"), None);

        let f = Fixture::new();
        let dir = f.dir.0.join("sidebar-icons");
        save_workspace(&f.db, Some("Other"), Some("Deck")).unwrap();
        save_group(&f.db, &id(1), Some("Deck")).unwrap();
        let valid = json!({"type": "icon", "value": "folder", "color": "blue"});
        let invalid = json!({"type": "icon", "value": "<svg/>", "color": "blue"});
        assert!(save_sidebar_icon(&f.db, &dir, "workspace", "Deck", Some(invalid), None).is_err());
        save_sidebar_icon(&f.db, &dir, "workspace", "Deck", Some(valid.clone()), None).unwrap();
        save_sidebar_icon(&f.db, &dir, "group", "Deck", Some(valid.clone()), None).unwrap();
        let upload = STANDARD.encode(&gif);
        let image = json!({"type": "image", "value": "gif", "color": "sky"});
        save_sidebar_icon(&f.db, &dir, "workspace", "Deck", Some(image), Some(&upload)).unwrap();
        let stored = f.index()["sidebarIcons"]["workspace"]["Deck"].clone();
        let file = stored["value"].as_str().unwrap();
        assert_eq!(sidebar_image_ext(file), Some("gif"));
        assert_eq!(fs::read(dir.join(file)).unwrap(), gif);
        assert!(rename_workspace(&f.db, "deck", "Deck 2").unwrap());
        assert_eq!(f.index()["sidebarIcons"]["workspace"]["Deck 2"], stored);
        assert!(delete_workspace(&f.db, "Deck 2").unwrap());
        assert_eq!(f.index()["sidebarIcons"]["workspace"], json!({}));
        assert!(rename_group(&f.db, &json!([id(1)]), "deck", "Deck 2").unwrap());
        assert_eq!(f.index()["sidebarIcons"]["group"]["Deck 2"], valid);
        assert!(delete_group(&f.db, &json!([id(1)]), "Deck 2").unwrap());
        assert_eq!(f.index()["sidebarIcons"]["group"], json!({}));
    }

    #[test]
    fn model_workspaces_user_conflicts_and_workspace_group_edits() {
        let f = Fixture::new();
        assert_eq!(f.index()["workspaces"], json!({}));
        assert_eq!(f.index()["modelWorkspaces"], 0);
        assert!(!save_workspace(&f.db, Some(""), Some("Deck")).unwrap());
        assert!(!save_workspace(&f.db, Some(&"x".repeat(501)), Some("Deck")).unwrap());
        assert!(!save_workspace(&f.db, Some("Deck"), Some(&"x".repeat(41))).unwrap());
        assert!(!save_workspace(&f.db, None, Some("Deck")).unwrap());
        assert!(!save_workspace(&f.db, Some("Deck"), None).unwrap());
        assert!(save_workspace(&f.db, Some(" Support "), Some(" Mine ")).unwrap());
        f.db.execute("INSERT INTO group_workspace (name, workspace, origin) VALUES ('Plan', 'Deck', 'model')", []).unwrap();
        assert_eq!(f.index()["workspaces"], json!({"Support": "Mine", "Plan": "Deck"}));
        assert_eq!(f.index()["modelWorkspaces"], 1);
        assert!(save_workspace(&f.db, Some("plan"), Some("User")).unwrap());
        assert_eq!(f.index()["workspaces"], json!({"Support": "Mine", "plan": "User"}));
        assert_eq!(f.index()["modelWorkspaces"], 0);
        assert!(save_workspace(&f.db, Some("SUPPORT"), Some("  ")).unwrap());
        assert_eq!(f.index()["workspaces"], json!({"plan": "User"}));
        assert_eq!(all(&f.db, "PRAGMA user_version", []).unwrap()[0]["user_version"], 10);
        f.write("a", &f.user("alpha", "2026-05-01T00:00:00Z"));
        f.write("b", &f.user("beta", "2026-05-02T00:00:00Z"));
        f.write("c", &f.user("gamma", "2026-05-03T00:00:00Z"));
        f.write("d", &f.user("delta", "2026-05-04T00:00:00Z"));
        for n in ["a", "b", "c", "d"] { f.sync(n); }

        assert!(save_workspace(&f.db, Some("AlphaGroup"), Some("AlphaSpace")).unwrap());
        assert!(save_organization(&f.db, &id("a"), &json!({"pinned": false, "space": "AlphaSpace", "tags": []})).unwrap());
        assert!(save_group(&f.db, &id("a"), Some("AlphaGroup")).unwrap());
        assert!(delete_workspace(&f.db, "alphaspace").unwrap());
        assert!(!all(&f.db, "SELECT id FROM sessions WHERE id = ?", [id("a")]).unwrap().is_empty());
        assert_eq!(f.session("a")["space"], Value::Null);
        assert_eq!(f.session("a")["userGroup"], "AlphaGroup");
        assert!(all(&f.db, "SELECT 1 FROM group_workspace WHERE workspace = ? COLLATE NOCASE", ["AlphaSpace"]).unwrap().is_empty());

        assert!(save_workspace(&f.db, Some("BetaGroup"), Some("OldSpace")).unwrap());
        assert!(save_organization(&f.db, &id("b"), &json!({"pinned": false, "space": "OldSpace", "tags": []})).unwrap());
        assert!(rename_workspace(&f.db, "oldspace", "NewSpace").unwrap());
        assert_eq!(f.index()["workspaces"]["BetaGroup"], "NewSpace");
        assert_eq!(f.session("b")["space"], "NewSpace");
        assert_eq!(all(&f.db, "SELECT origin FROM group_workspace WHERE name = ?", ["BetaGroup"]).unwrap()[0]["origin"], "user");

        assert!(save_workspace_parent(&f.db, "PA", "PB").unwrap());
        assert_eq!(f.index()["workspaceParents"]["PA"], "PB");
        assert!(!save_workspace_parent(&f.db, "pb", "PA").unwrap());
        assert!(!save_workspace_parent(&f.db, "PA", "pa").unwrap());
        assert!(save_workspace_parent(&f.db, "PB", "PC").unwrap());
        assert!(!save_workspace_parent(&f.db, "PC", "PA").unwrap());
        assert!(rename_workspace(&f.db, "pb", "PBx").unwrap());
        assert_eq!(f.index()["workspaceParents"], json!({"PA": "PBx", "PBx": "PC"}));
        assert!(delete_workspace(&f.db, "PBx").unwrap());
        assert_eq!(f.index()["workspaceParents"], json!({"PA": "PC"}));
        assert!(delete_workspace(&f.db, "PC").unwrap());
        assert_eq!(f.index()["workspaceParents"], json!({}));

        assert!(save_group(&f.db, &id("a"), Some("Shared")).unwrap());
        assert!(save_group(&f.db, &id("b"), Some("Shared")).unwrap());
        assert!(save_group(&f.db, &id("c"), Some("Shared")).unwrap());
        assert!(save_workspace(&f.db, Some("Shared"), Some("KeepSpace")).unwrap());
        assert!(save_organization(&f.db, &id("b"), &json!({"pinned": false, "space": "", "tags": []})).unwrap());
        assert!(save_organization(&f.db, &id("c"), &json!({"pinned": true, "space": "OtherSpace", "tags": ["keep"]})).unwrap());
        assert!(delete_group(&f.db, &json!([id("a"), id("b"), id("c")]), "Shared").unwrap());
        assert_eq!(f.session("a")["space"], "KeepSpace");
        assert_eq!(f.session("b")["space"], "KeepSpace");
        assert_eq!(f.session("c")["space"], "OtherSpace");
        assert_eq!(f.session("c")["pinned"], true);
        assert_eq!(f.session("c")["tags"], json!(["keep"]));
        assert_eq!(f.session("a")["topic"], Value::Null);
        assert_eq!(f.session("a")["userGroup"], Value::Null);
        assert_eq!(f.session("a")["noGroup"], true);
        f.db.execute("INSERT INTO session_auto (session_id, topic) VALUES (?, 'AutoTopic')", [id("a")]).unwrap();
        assert_eq!(f.session("a")["topic"], Value::Null);
        assert_eq!(f.session("a")["userGroup"], Value::Null);
        assert!(all(&f.db, "SELECT 1 FROM group_workspace WHERE name = ?", ["Shared"]).unwrap().is_empty());

        assert!(save_group(&f.db, &id("d"), Some("NoWs")).unwrap());
        assert_eq!(f.session("d")["space"], Value::Null);
        assert!(delete_group(&f.db, &json!([id("d")]), "NoWs").unwrap());
        assert_eq!(f.session("d")["space"], Value::Null);
        assert_eq!(f.session("d")["userGroup"], Value::Null);
        assert_eq!(f.session("d")["noGroup"], true);

        assert!(save_group(&f.db, &id("a"), Some("FromName")).unwrap());
        assert!(save_workspace(&f.db, Some("FromName"), Some("Ws1")).unwrap());
        assert!(rename_group(&f.db, &json!([id("a")]), "FromName", "ToName").unwrap());
        assert_eq!(f.session("a")["userGroup"], "ToName");
        assert_eq!(f.index()["workspaces"]["ToName"], "Ws1");
        assert!(f.index()["workspaces"].get("FromName").is_none());

        assert!(save_group(&f.db, &id("b"), Some("Source")).unwrap());
        assert!(save_workspace(&f.db, Some("Source"), Some("WsSource")).unwrap());
        assert!(save_workspace(&f.db, Some("Target"), Some("WsTarget")).unwrap());
        assert!(rename_group(&f.db, &json!([id("b")]), "Source", "Target").unwrap());
        assert_eq!(f.session("b")["userGroup"], "Target");
        assert_eq!(f.index()["workspaces"]["Target"], "WsTarget");
        assert!(f.index()["workspaces"].get("Source").is_none());

        assert!(save_group(&f.db, &id("c"), Some("mixed")).unwrap());
        assert!(save_workspace(&f.db, Some("mixed"), Some("WsCase")).unwrap());
        assert!(rename_group(&f.db, &json!([id("c")]), "mixed", "Mixed").unwrap());
        assert_eq!(f.session("c")["userGroup"], "Mixed");
        assert_eq!(f.index()["workspaces"]["Mixed"], "WsCase");
        assert_eq!(all(&f.db, "SELECT name FROM group_workspace WHERE name = ?", ["mixed"]).unwrap()[0]["name"], "Mixed");
        let gw = || all(&f.db, "SELECT name, workspace, origin FROM group_workspace ORDER BY name", []).unwrap();
        let sg = || all(&f.db, "SELECT session_id, name FROM session_group ORDER BY session_id", []).unwrap();
        let so = || all(&f.db, "SELECT session_id, pinned, space, tags FROM session_org ORDER BY session_id", []).unwrap();
        let snap = (gw(), sg(), so());
        assert!(!rename_group(&f.db, &json!([]), "ToName", "Other").unwrap());
        assert!(!rename_group(&f.db, &json!(["not-a-uuid"]), "ToName", "Other").unwrap());
        assert!(!rename_group(&f.db, &json!([id("a"), "not-a-uuid"]), "ToName", "Other").unwrap());
        assert!(!rename_group(&f.db, &json!([id("a"), 1]), "ToName", "Other").unwrap());
        assert!(!delete_group(&f.db, &json!([]), "ToName").unwrap());
        assert!(!delete_group(&f.db, &json!(["not-a-uuid"]), "ToName").unwrap());
        assert!(!delete_group(&f.db, &json!([id("a"), "x"]), "ToName").unwrap());
        assert_eq!(gw(), snap.0);
        assert_eq!(sg(), snap.1);
        assert_eq!(so(), snap.2);
    }

    #[test]
    fn group_parent_rejects_cycles_and_cascades_workspace() {
        let f = Fixture::new();
        save_workspace(&f.db, Some("Root"), Some("Work")).unwrap();
        save_workspace(&f.db, Some("Child"), Some("Other")).unwrap();
        save_group_parent(&f.db, "Grandchild", Some("Child")).unwrap();
        save_group_parent(&f.db, "Child", Some("root")).unwrap();
        assert_eq!(f.index()["workspaces"], json!({"Root": "Work", "Child": "Work", "Grandchild": "Work"}));
        let before = snapshot_projects(&f.db).unwrap();
        assert!(save_group_parent(&f.db, "Root", Some("grandchild")).is_err());
        assert!(save_group_parent(&f.db, "Child", Some("CHILD")).is_err());
        assert_eq!(snapshot_projects(&f.db).unwrap(), before);

        save_workspace(&f.db, Some("Grandchild"), Some("Moved")).unwrap();
        assert_eq!(f.index()["workspaces"], json!({"Root": "Moved", "Child": "Moved", "Grandchild": "Moved"}));
        save_group_parent(&f.db, "Child", None).unwrap();
        save_workspace(&f.db, Some("Child"), Some("")).unwrap();
        assert_eq!(f.index()["workspaces"], json!({"Root": "Moved"}));
        assert_eq!(f.index()["groupParents"], json!({"Grandchild": "Child"}));

        f.db.execute("INSERT INTO group_workspace (name, workspace, origin)
            VALUES ('Child', 'Model', 'model'), ('Grandchild', 'Model', 'model')", []).unwrap();
        assert_eq!(f.index()["workspaces"], json!({"Root": "Moved", "Child": "Model", "Grandchild": "Model"}));
    }

    #[test]
    fn project_rename_and_delete_keep_metadata_and_nesting_consistent() {
        let f = Fixture::new();
        f.short();
        save_workspace(&f.db, Some("Root"), Some("Work")).unwrap();
        save_workspace_parent(&f.db, "Work", "Outer").unwrap();
        save_workspace_parent(&f.db, "Inner", "Work").unwrap();
        save_project_meta(&f.db, "workspace", "Work", "Workspace", Some("C:/work"), Some(4)).unwrap();
        save_project_meta(&f.db, "group", "Child", "Group", None, None).unwrap();
        save_group_parent(&f.db, "Child", Some("Root")).unwrap();
        save_group_parent(&f.db, "Grandchild", Some("Child")).unwrap();
        save_group(&f.db, &id(1), Some("Child")).unwrap();

        assert!(rename_workspace(&f.db, "work", "New Work").unwrap());
        assert!(rename_group(&f.db, &json!([id(1)]), "child", "New Child").unwrap());
        let index = f.index();
        assert_eq!(index["projectMeta"]["workspace"], json!({"New Work": {"description": "Workspace", "folder": "C:/work", "position": 4}}));
        assert_eq!(index["projectMeta"]["group"], json!({"New Child": {"description": "Group", "folder": null, "position": null}}));
        assert_eq!(index["groupParents"], json!({"New Child": "Root", "Grandchild": "New Child"}));
        assert_eq!(index["workspaceParents"], json!({"New Work": "Outer", "Inner": "New Work"}));
        assert_eq!(f.session(1)["userGroup"], "New Child");

        assert!(delete_group(&f.db, &json!([id(1)]), "new child").unwrap());
        assert_eq!(f.index()["groupParents"], json!({"Grandchild": "Root"}));
        assert_eq!(f.session(1)["userGroup"], "Root");
        assert!(delete_group(&f.db, &json!([id(1)]), "Root").unwrap());
        assert_eq!(f.session(1)["space"], "New Work");
        assert_eq!(f.session(1)["noGroup"], true);
        assert_eq!(f.index()["workspaces"], json!({"Grandchild": "New Work"}));
        assert!(delete_workspace(&f.db, "NEW WORK").unwrap());
        let index = f.index();
        assert_eq!(index["groupParents"], json!({}));
        assert_eq!(index["workspaceParents"], json!({"Inner": "Outer"}));
        assert_eq!(index["workspaces"], json!({}));
        assert_eq!(index["projectMeta"], json!({"workspace": {}, "group": {}, "chat": {}}));
    }

    #[test]
    fn projects_convert_both_directions() {
        let f = Fixture::new();
        f.short();
        save_organization(&f.db, &id(1), &json!({"pinned": true, "space": "", "tags": ["keep"]})).unwrap();
        save_group(&f.db, &id(1), Some("Project")).unwrap();
        save_group(&f.db, &id(2), Some("Grandchild")).unwrap();
        save_workspace(&f.db, Some("Parent"), Some("Work")).unwrap();
        save_group_parent(&f.db, "Project", Some("Parent")).unwrap();
        save_group_parent(&f.db, "Child", Some("Project")).unwrap();
        save_group_parent(&f.db, "Grandchild", Some("Child")).unwrap();
        save_project_meta(&f.db, "group", "Project", "Description", Some("C:/project"), Some(3)).unwrap();
        let icon = json!({"type": "icon", "value": "folder", "color": "blue"});
        save_sidebar_icon(&f.db, &f.dir.0, "group", "Project", Some(icon.clone()), None).unwrap();

        save_project_meta(&f.db, "workspace", "project", "Collision", None, None).unwrap();
        let before = snapshot_projects(&f.db).unwrap();
        assert!(convert_project(&f.db, "group", "Project", None).is_err());
        assert_eq!(snapshot_projects(&f.db).unwrap(), before);
        save_project_meta(&f.db, "workspace", "Project", "", None, None).unwrap();
        convert_project(&f.db, "group", "Project", None).unwrap();
        let index = f.index();
        assert_eq!(index["groupParents"], json!({"Grandchild": "Child"}));
        assert_eq!(index["workspaces"], json!({"Parent": "Work", "Child": "Project", "Grandchild": "Project"}));
        assert_eq!(index["projectMeta"]["workspace"]["Project"], json!({"description": "Description", "folder": "C:/project", "position": 3}));
        assert_eq!(index["projectMeta"]["group"], json!({}));
        assert_eq!(index["sidebarIcons"]["workspace"]["Project"], icon);
        assert_eq!(f.session(1)["space"], "Project");
        assert_eq!(f.session(1)["userGroup"], Value::Null);
        assert_eq!(snapshot_projects(&f.db).unwrap()["session_group"], json!([{"session_id": id(2), "name": "Grandchild"}]));

        save_workspace_parent(&f.db, "Project", "Outer").unwrap();
        save_workspace_parent(&f.db, "Inner", "Project").unwrap();
        assert!(convert_project(&f.db, "workspace", "Project", Some("Grandchild")).is_err());
        convert_project(&f.db, "workspace", "Project", Some("Parent")).unwrap();
        let index = f.index();
        assert_eq!(index["groupParents"], json!({"Project": "Parent", "Child": "Project", "Grandchild": "Child"}));
        assert_eq!(index["workspaceParents"], json!({"Inner": "Outer"}));
        assert_eq!(index["workspaces"], json!({"Parent": "Work", "Project": "Work", "Child": "Work", "Grandchild": "Work"}));
        assert_eq!(index["projectMeta"]["group"]["Project"], json!({"description": "Description", "folder": "C:/project", "position": 3}));
        assert_eq!(index["projectMeta"]["workspace"], json!({}));
        assert_eq!(index["sidebarIcons"]["group"]["Project"], icon);
        assert_eq!(f.session(1)["userGroup"], "Project");
        assert_eq!(f.session(1)["space"], Value::Null);
        assert_eq!(f.session(1)["pinned"], true);
        assert_eq!(f.session(1)["tags"], json!(["keep"]));

        convert_project(&f.db, "group", "Project", None).unwrap();
        convert_project(&f.db, "workspace", "Project", None).unwrap();
        assert_eq!(f.index()["groupParents"], json!({"Child": "Project", "Grandchild": "Child"}));
        assert_eq!(f.index()["workspaces"], json!({"Parent": "Work"}));
    }

    fn seed_project_chats(f: &Fixture, count: u64) -> Vec<String> {
        let tx = f.db.unchecked_transaction().unwrap();
        let ids: Vec<_> = (1..=count).map(|n| format!("00000000-0000-4000-8000-{n:012x}")).collect();
        {
            let mut insert = tx.prepare("INSERT INTO sessions (id, file, cwd, size, offset, turns, last_at)
                VALUES (?1, ?1, ?2, 0, 0, 1, '2026-01-01T00:00:00Z')").unwrap();
            for id in &ids { insert.execute(params![id, f.cwd]).unwrap(); }
        }
        tx.commit().unwrap();
        ids
    }

    #[test]
    fn project_placements_batch_publishes_once_and_can_be_undone() {
        let f = Fixture::new();
        let ids = seed_project_chats(&f, 2000);
        let unindexed = id(0);
        let tags = r##"["#keep", "KEEP"]"##;
        f.db.execute("INSERT INTO session_org VALUES (?, 1, 'Work', ?)", params![ids[0], tags]).unwrap();
        f.db.execute("INSERT INTO session_auto (session_id, topic) VALUES (?, 'Suggested')", [&ids[1]]).unwrap();
        f.db.execute("INSERT INTO session_org VALUES (?, 0, 'Elsewhere', '[]')", [&unindexed]).unwrap();
        let before = snapshot_projects(&f.db).unwrap();
        let mut placements: Vec<ProjectPlacement> = ids.iter().map(|id|
            serde_json::from_value(json!({"id": id, "space": "work", "group": null})).unwrap()).collect();
        placements.push(serde_json::from_value(json!({"id": unindexed, "group": "Moved"})).unwrap());
        let position = ProjectPosition { name: ids[0].clone(), description: "First".into(), folder: None, position: 1 };

        let index = Index::default();
        let (jobs, inbox) = mpsc::channel();
        *index.jobs.lock().unwrap() = Some(jobs);
        let (published, lists) = mpsc::channel();
        let wait = queue_job(&index, move |db| {
            let next = update_project_layout(db, false, |tx| place_project_sessions(tx, &placements, &[position]))?;
            published.send(next).unwrap();
            Ok(())
        });
        let started = Instant::now();
        let (mut held, mut last_link) = (VecDeque::new(), None);
        serve_jobs(&f.db, &inbox, &mut held, &mut last_link, |_| panic!("Unexpected second publication"));
        wait(JOB_START).unwrap();
        assert!(started.elapsed() < JOB_START, "Batch took {:?}", started.elapsed());
        let list = lists.try_recv().unwrap();
        assert_eq!(lists.try_iter().count(), 0);
        let sessions = list["sessions"].as_array().unwrap();
        assert_eq!(sessions.len(), 2000);
        assert!(sessions.iter().all(|session| session["space"] == "Work" && session["noGroup"] == true));
        assert_eq!(list["projectMeta"]["chat"][&ids[0]]["description"], "First");
        assert_eq!(f.db.query_row("SELECT position FROM project_meta WHERE kind = 'chat' AND name = ?",
            [&ids[0]], |row| row.get::<_, i64>(0)).unwrap(), 1);
        assert_eq!(all(&f.db, "SELECT g.name, o.space FROM session_group g JOIN session_org o USING(session_id)
            WHERE session_id = ?", [&unindexed]).unwrap()[0], json!({"name": "Moved", "space": "Elsewhere"}));
        assert_eq!(all(&f.db, "SELECT pinned, tags FROM session_org WHERE session_id = ?", [&ids[0]]).unwrap()[0], json!({"pinned": 1, "tags": tags}));

        let invalid: Vec<ProjectPlacement> = serde_json::from_value(json!([
            {"id": ids[0], "space": "Changed"}, {"id": "", "space": "Changed", "group": null}
        ])).unwrap();
        let placed = snapshot_projects(&f.db).unwrap();
        assert!(update_project_layout(&f.db, false, |tx| place_project_sessions(tx, &invalid, &[])).is_err());
        assert_eq!(snapshot_projects(&f.db).unwrap(), placed);

        let expected = before.clone();
        let wait = enqueue_project_job(&index, move |db| restore_projects(db, &before), |_| {});
        serve_jobs(&f.db, &inbox, &mut held, &mut last_link, |_| panic!("Unexpected publication"));
        wait(None).unwrap();
        assert_eq!(snapshot_projects(&f.db).unwrap(), expected);
    }

    #[test]
    fn large_project_layout_conversion_rolls_back_and_restores_both_directions() {
        let f = Fixture::new();
        let ids = seed_project_chats(&f, 2000);
        f.db.execute("INSERT INTO session_group SELECT id, 'Source' FROM sessions", []).unwrap();
        save_group_parent(&f.db, "Child", Some("Source")).unwrap();
        save_group_parent(&f.db, "Grandchild", Some("Child")).unwrap();
        save_project_meta(&f.db, "group", "Source", "Before", Some("C:/old"), Some(2)).unwrap();
        save_project_meta(&f.db, "workspace", "Outer", "", None, Some(1)).unwrap();
        let icon = json!({"type": "icon", "value": "folder", "color": "blue"});
        save_sidebar_icon(&f.db, &f.dir.0, "group", "Source", Some(icon.clone()), None).unwrap();
        let before = snapshot_projects(&f.db).unwrap();
        let conversion: ProjectConversion = serde_json::from_value(json!({
            "kind": "group", "name": "Source", "rename": "Destination", "description": "After",
            "folder": "C:/project", "position": 7, "groups": [{"name": "New", "position": 3}],
            "placements": ids.iter().take(1000).map(|id| json!({"id": id, "space": "", "group": "New"})).collect::<Vec<_>>()
        })).unwrap();

        f.db.execute_batch(&format!("CREATE TEMP TRIGGER fail_placement BEFORE INSERT ON session_group
            WHEN NEW.session_id = '{}' BEGIN SELECT RAISE(ABORT, 'placement blocked'); END", ids[500])).unwrap();
        let result = update_project_layout(&f.db, false, |tx| convert_project_layout(tx, &conversion));
        assert!(result.unwrap_err().to_string().contains("placement blocked"));
        assert_eq!(snapshot_projects(&f.db).unwrap(), before);
        f.db.execute_batch("DROP TRIGGER fail_placement").unwrap();

        let list = update_project_layout(&f.db, false, |tx| convert_project_layout(tx, &conversion)).unwrap();
        let converted = snapshot_projects(&f.db).unwrap();
        assert_eq!(list["groupParents"], json!({"Grandchild": "Child"}));
        assert_eq!(list["workspaces"], json!({"Child": "Destination", "Grandchild": "Destination", "New": "Destination"}));
        assert_eq!(list["sidebarIcons"]["workspace"]["Destination"], icon);
        assert_eq!(list["projectMeta"]["workspace"]["Destination"], json!({"description":"After", "folder":"C:/project", "position":7}));
        assert_eq!(list["projectMeta"]["group"]["New"]["position"], 3);
        let sessions = list["sessions"].as_array().unwrap();
        assert_eq!(sessions.len(), 2000);
        for session in sessions {
            if ids[..1000].iter().any(|id| session["id"] == *id) {
                assert_eq!(session["userGroup"], "New");
                assert_eq!(session["space"], Value::Null);
            } else {
                assert_eq!(session["userGroup"], Value::Null);
                assert_eq!(session["space"], "Destination");
            }
        }

        let reverse = serde_json::from_value(json!({
            "kind": "workspace", "name": "Destination", "workspace": "Outer",
            "description": "After", "folder": "C:/project", "position": 4
        })).unwrap();
        let list = update_project_layout(&f.db, false, |tx| convert_project_layout(tx, &reverse)).unwrap();
        assert_eq!(list["groupParents"], json!({"Child": "Destination", "Grandchild": "Child", "New": "Destination"}));
        assert_eq!(list["workspaces"], json!({"Child": "Outer", "Destination": "Outer", "Grandchild": "Outer", "New": "Outer"}));
        assert_eq!(list["sidebarIcons"]["group"]["Destination"], icon);
        assert_eq!(list["projectMeta"]["group"]["Destination"]["position"], 4);
        let sessions = list["sessions"].as_array().unwrap();
        assert_eq!(sessions.len(), 2000);
        assert!(sessions.iter().all(|session| session["space"].is_null()));
        assert_eq!(sessions.iter().filter(|session| session["userGroup"] == "Destination").count(), 1000);
        assert_eq!(sessions.iter().filter(|session| session["userGroup"] == "New").count(), 1000);
        restore_projects(&f.db, &converted).unwrap();
        assert_eq!(snapshot_projects(&f.db).unwrap(), converted);
        restore_projects(&f.db, &before).unwrap();
        assert_eq!(snapshot_projects(&f.db).unwrap(), before);
    }

    #[test]
    fn empty_group_and_workspace_are_projects() {
        let f = Fixture::new();
        save_project_meta(&f.db, "group", "Empty group", "", Some("F:/own"), Some(1)).unwrap();
        save_project_meta(&f.db, "workspace", "Empty space", "", None, Some(1)).unwrap();
        let created = f.index();
        assert_eq!(created["projectMeta"]["group"], json!({"Empty group": {"description": "", "folder": "F:/own", "position": 1}}));
        assert_eq!(created["projectMeta"]["workspace"], json!({"Empty space": {"description": "", "folder": null, "position": 1}}));
        let reopened = open_index(f.dir.0.join("nested/deck.db").to_str().unwrap()).unwrap();
        assert_eq!(list_index(&reopened).unwrap()["projectMeta"], created["projectMeta"]);
        let snapshot = snapshot_projects(&f.db).unwrap();
        assert!(rename_group(&f.db, &json!([]), "Empty group", "Renamed group").unwrap());
        assert!(rename_workspace(&f.db, "Empty space", "Renamed space").unwrap());
        assert_eq!(f.index()["projectMeta"]["group"]["Renamed group"]["folder"], "F:/own");
        assert_eq!(f.index()["projectMeta"]["workspace"]["Renamed space"]["position"], 1);
        convert_project(&f.db, "group", "Renamed group", None).unwrap();
        assert_eq!(f.index()["projectMeta"]["workspace"]["Renamed group"]["folder"], "F:/own");
        convert_project(&f.db, "workspace", "Renamed group", None).unwrap();
        assert_eq!(f.index()["projectMeta"]["group"]["Renamed group"]["folder"], "F:/own");
        assert!(delete_group(&f.db, &json!([]), "Renamed group").unwrap());
        assert!(delete_workspace(&f.db, "Renamed space").unwrap());
        assert_eq!(f.index()["projectMeta"], json!({"workspace": {}, "group": {}, "chat": {}}));
        restore_projects(&f.db, &snapshot).unwrap();
        assert_eq!(f.index()["projectMeta"], created["projectMeta"]);
    }

    #[test]
    fn scan_keeps_an_unchanged_row_under_a_junction_alias() {
        let f = Fixture::new();
        let root = f.dir.0.join("projects");
        let alias = f.dir.0.join("alias");
        crate::accounts::make_junction(&alias, &root.canonicalize().unwrap()).unwrap();
        let roots = ScanRoots::new([root.clone(), alias.clone()]);
        assert_eq!(roots.unique, [root.clone()]);
        assert_eq!(ScanRoots::new([alias.clone(), root]).unique, [alias.clone()]);
        f.write(1, &f.user("hello", "2026-01-01T00:00:00Z"));
        let file = alias.join("p").join(format!("{}.jsonl", id(1)));
        assert_eq!(roots.file_key(file.to_str().unwrap()), roots.file_key(&f.file(1)));
        #[cfg(windows)]
        assert_eq!(roots.file_key(&file.to_string_lossy().to_uppercase()), roots.file_key(&f.file(1)));
        sync_file(&f.db, file.to_str().unwrap(), None).unwrap();
        let initial = f.db.total_changes();
        let row = f.row(1);
        assert_eq!(row["file"], json!(file));
        assert!(!scan_roots(&f.db, &roots, |_, total| assert_eq!(total, 1), None).unwrap());
        assert_eq!(f.db.total_changes(), initial);
        assert_eq!(f.row(1), row);
        assert_eq!(f.listed(), [json!(id(1))]);

        fs::remove_file(f.file(1)).unwrap();
        assert!(scan_roots(&f.db, &roots, |_, total| assert_eq!(total, 0), None).unwrap());
        assert!(f.listed().is_empty());
    }

    #[test]
    fn project_jobs_run_during_the_scan_or_give_up() {
        let f = Fixture::new();
        f.write(1, &f.user("hello", "2026-01-01T00:00:00Z"));
        let index = Index::default();
        let (jobs, inbox) = mpsc::channel();
        *index.jobs.lock().unwrap() = Some(jobs);
        let wait = queue_job(&index, |db| save_project_meta(db, "group", "During", "", None, Some(1)));
        index.send(Msg::Stop).unwrap();
        let (mut held, mut last_link) = (VecDeque::new(), None);
        let mut ran_before_end = false;
        let root = f.dir.0.join("projects").to_string_lossy().into_owned();
        scan_serving(&f.db, &[root], |done, total| {
            if done == total { ran_before_end = !f.index()["projectMeta"]["group"]["During"].is_null(); }
        }, Some(&mut || serve_jobs(&f.db, &inbox, &mut held, &mut last_link, |_| {}))).unwrap();
        assert!(ran_before_end);
        assert_eq!(wait(Duration::ZERO), Ok(()));
        assert!(matches!(held.pop_front(), Some(Msg::Stop)));
        let stuck = queue_job(&index, |db| save_project_meta(db, "group", "Late", "", None, Some(2)));
        assert!(stuck(Duration::from_millis(10)).is_err());
        serve_jobs(&f.db, &inbox, &mut held, &mut last_link, |_| {});
        assert!(f.index()["projectMeta"]["group"]["Late"].is_null());
    }

    #[test]
    fn project_job_waits_past_start_deadline_once_claimed() {
        let f = Fixture::new();
        let index = Index::default();
        let (jobs, inbox) = mpsc::channel();
        *index.jobs.lock().unwrap() = Some(jobs);
        let (started, running) = mpsc::channel();
        let (release, blocked) = mpsc::channel();
        let wait = queue_job(&index, move |db| {
            started.send(()).unwrap();
            blocked.recv().unwrap();
            save_project_meta(db, "group", "Claimed", "", None, Some(1))
        });
        let worker = thread::spawn(move || {
            serve_jobs(&f.db, &inbox, &mut VecDeque::new(), &mut None, |_| {});
            f
        });
        running.recv().unwrap();
        let (reply, result) = mpsc::channel();
        let caller = thread::spawn(move || reply.send(wait(Duration::ZERO)).unwrap());
        let premature = result.recv_timeout(Duration::from_millis(20));
        release.send(()).unwrap();
        assert_eq!(premature, Err(RecvTimeoutError::Timeout));
        assert_eq!(result.recv().unwrap(), Ok(()));
        caller.join().unwrap();
        assert_eq!(worker.join().unwrap().index()["projectMeta"]["group"]["Claimed"]["position"], 1);
    }

    #[test]
    fn edits_complete_while_a_long_scan_writes() {
        let f = Fixture::new();
        let file = f.dir.0.join("contended.db").to_string_lossy().into_owned();
        let db = open_index(&file).unwrap();
        let tx = db.unchecked_transaction().unwrap();
        for n in 0..400 {
            tx.execute("INSERT INTO sessions (id, file, size, offset, turns, mtime) VALUES (?1, ?1, 0, 0, 0, 0)", [n.to_string()]).unwrap();
            tx.execute("INSERT INTO session_text (session_id, body) VALUES (?1, 'words')", [n.to_string()]).unwrap();
        }
        tx.commit().unwrap();
        let other = open_index(&file).unwrap();
        other.busy_timeout(Duration::from_secs(1)).unwrap();
        let index = Index::default();
        let (jobs, inbox) = mpsc::channel();
        *index.jobs.lock().unwrap() = Some(jobs);
        let (started, running) = mpsc::channel();
        let finished = Arc::new(AtomicBool::new(false));
        let done = finished.clone();
        let scanning = thread::spawn(move || {
            // Every removal burns CPU in a trigger, so the whole pass is far more than a second of write work.
            db.execute_batch("CREATE TEMP TRIGGER slow AFTER DELETE ON sessions BEGIN
                SELECT COUNT(*) FROM (WITH RECURSIVE c(x) AS (SELECT 1 UNION ALL SELECT x + 1 FROM c WHERE x < 40000) SELECT x FROM c); END").unwrap();
            let (mut held, mut last_link) = (VecDeque::new(), None);
            let began = Instant::now();
            scan_serving(&db, &[], |_, _| {}, Some(&mut || {
                let _ = started.send(());
                serve_jobs(&db, &inbox, &mut held, &mut last_link, |_| {});
            })).unwrap();
            done.store(true, Ordering::SeqCst);
            began.elapsed()
        });
        running.recv().unwrap();
        thread::sleep(Duration::from_millis(100));
        let queued = queue_job(&index, |db| save_project_meta(db, "group", "Queued", "", None, Some(1)));
        assert_eq!(queued(Duration::from_millis(1500)), Ok(()));
        save_project_meta(&other, "group", "Other", "", None, Some(2)).unwrap();
        assert!(!finished.load(Ordering::SeqCst));
        let took = scanning.join().unwrap();
        assert!(took > Duration::from_millis(1500), "scan too short to prove anything: {took:?}");
        let count = |sql: &str| other.query_row(sql, [], |r| r.get::<_, i64>(0)).unwrap();
        assert_eq!(count("SELECT (SELECT COUNT(*) FROM sessions) + (SELECT COUNT(*) FROM session_text)"), 0);
        assert_eq!(count("SELECT COUNT(*) FROM project_meta WHERE name IN ('Queued', 'Other')"), 2);
    }

    #[test]
    fn edits_complete_during_startup() {
        let f = Fixture::new();
        let file = f.dir.0.join("startup.db").to_string_lossy().into_owned();
        let index = Index::default();
        let (jobs, inbox) = mpsc::channel();
        *index.jobs.lock().unwrap() = Some(jobs);
        let edit = |name: &'static str| {
            let wait = queue_job(&index, move |db| save_project_meta(db, "group", name, "", None, Some(1)));
            thread::spawn(move || wait(Duration::from_secs(1)))
        };
        // Queued before the schema exists, then during a slow step.
        let migrating = edit("Migrating");
        let mut stepping = None;
        let (mut held, mut last_link) = (VecDeque::new(), None);
        open_serving(&file, &mut [
            &mut |_| {
                thread::sleep(Duration::from_millis(1500));
                stepping = Some(edit("Stepping"));
                Ok(())
            },
            &mut |_| { thread::sleep(Duration::from_millis(1500)); Ok(()) },
        ], |db| serve_jobs(db, &inbox, &mut held, &mut last_link, |_| {})).unwrap();
        assert_eq!(migrating.join().unwrap(), Ok(()));
        assert_eq!(stepping.unwrap().join().unwrap(), Ok(()));
    }

    #[test]
    fn edits_complete_during_the_text_row_read() {
        let f = Fixture::new();
        let file = f.dir.0.join("slow-read.db").to_string_lossy().into_owned();
        let db = open_index(&file).unwrap();
        db.execute("INSERT INTO sessions (id, file, size, offset, turns, mtime) VALUES ('gone', 'gone', 0, 0, 0, 0)", []).unwrap();
        let index = Index::default();
        let (jobs, inbox) = mpsc::channel();
        *index.jobs.lock().unwrap() = Some(jobs);
        let (started, running) = mpsc::channel();
        let scanning = thread::spawn(move || {
            // A temp view shadows the FTS table, and every row of it burns CPU, so the read takes seconds.
            db.execute_batch("CREATE TEMP TABLE slow_rows (id INTEGER PRIMARY KEY);
                WITH RECURSIVE c(x) AS (SELECT 1 UNION ALL SELECT x + 1 FROM c WHERE x < 600) INSERT INTO slow_rows SELECT x FROM c;
                CREATE TEMP VIEW session_text AS SELECT 'other' AS session_id, id AS rowid FROM slow_rows
                    WHERE (SELECT COUNT(*) FROM (WITH RECURSIVE c(x) AS (SELECT 1 UNION ALL SELECT x + 1 FROM c WHERE x < 40000 + 0 * slow_rows.id) SELECT x FROM c)) > 0;
                CREATE TEMP TRIGGER slow_delete INSTEAD OF DELETE ON session_text BEGIN SELECT 1; END;").unwrap();
            let (mut held, mut last_link) = (VecDeque::new(), None);
            let began = Instant::now();
            started.send(()).unwrap();
            scan_serving(&db, &[], |_, _| {}, Some(&mut || serve_jobs(&db, &inbox, &mut held, &mut last_link, |_| {}))).unwrap();
            began.elapsed()
        });
        running.recv().unwrap();
        thread::sleep(Duration::from_millis(300));
        let queued = queue_job(&index, |db| save_project_meta(db, "group", "Reading", "", None, Some(1)));
        let outcome = queued(Duration::from_secs(1));
        let took = scanning.join().unwrap();
        assert!(took > Duration::from_millis(1800), "read too short to prove anything: {took:?}");
        assert_eq!(outcome, Ok(()));
    }

    #[test]
    fn ninth_project_snapshot_evicts_the_first() {
        let mut snapshots = ProjectSnapshots::default();
        let ids: Vec<_> = (0..9).map(|n| snapshots.insert(json!(n).into()).unwrap()).collect();
        assert_eq!(ids.iter().collect::<HashSet<_>>().len(), 9);
        assert!(snapshots.snapshots.iter().all(|(id, _)| id != &ids[0]));
        assert_eq!(snapshots.snapshots.len(), 8);
        for (n, id) in ids.iter().enumerate().skip(1) {
            assert_eq!(snapshots.get(id).unwrap().as_ref(), &json!(n));
        }
    }

    #[test]
    fn expired_project_snapshot_errors() {
        let mut snapshots = ProjectSnapshots::default();
        let expired = snapshots.insert(json!({}).into()).unwrap();
        for _ in 0..8 {
            snapshots.insert(json!({}).into()).unwrap();
        }
        let error = crate::i18n::t("projects.error.snapshot-expired", &[]);
        assert_eq!(snapshots.get(&expired).unwrap_err(), error);
    }

    #[test]
    fn project_snapshot_matches_group_names_case_insensitively() {
        let snapshot = json!({"session_group": [
            {"session_id": id(1), "name": "Équipe"},
            {"session_id": id(2), "name": "Other"},
        ]});
        assert_eq!(snapshot_group_ids(&snapshot, "ÉQUIPE").collect::<Vec<_>>(), vec![id(1)]);
        assert_eq!(snapshot_group_ids(&snapshot, "équipe").collect::<Vec<_>>(), vec![id(1)]);
    }

    fn project_change_fixture() -> (Fixture, Vec<ProjectWrite>) {
        let f = Fixture::new();
        f.short();
        f.write(2, &f.user("second chat", "2026-02-02T00:00:00Z"));
        f.sync(2);
        save_session_title(&f.db, &id(1), Some("Original")).unwrap();
        save_workspace(&f.db, Some("Root"), Some("Work")).unwrap();
        save_group_parent(&f.db, "Child", Some("Root")).unwrap();
        save_workspace_parent(&f.db, "Work", "Outer").unwrap();
        save_project_meta(&f.db, "workspace", "Work", "Before", None, None).unwrap();
        let upload = "R0lGODlhAQABAIAAAAAAAP///yH5BAEAAAAALAAAAAABAAEAAAIBRAA7";
        let image = json!({"type": "image", "value": "gif", "color": "sky"});
        save_sidebar_icon(&f.db, &f.dir.0, "workspace", "Work", Some(image.clone()), Some(upload)).unwrap();
        let writes = serde_json::from_value(json!([
            {"write": "projects_meta_set", "kind": "workspace", "name": "Work", "description": "Updated"},
            {"write": "groups_set_parent", "name": "Child", "parent": "Other"},
            {"write": "workspaces_set_parent", "name": "Work", "parent": "New outer"},
            {"write": "sessions_set_title", "id": id(1), "title": "First edit"},
            {"write": "sessions_set_title", "id": id(1), "title": " Last edit "},
            {"write": "sessions_set_title", "id": id(2), "title": "New title"},
            {"write": "sidebar_icon_set", "kind": "workspace", "name": " Work ", "icon": image, "upload": upload},
            {"write": "sessions_place", "placements": [{"id": id(1), "space": "Work", "group": "Child"}]},
            {"write": "workspaces_rename", "from": "Work", "to": "Next"}
        ])).unwrap();
        (f, writes)
    }

    #[test]
    fn project_change_restores_all_rows_on_failure() {
        let (f, mut writes) = project_change_fixture();
        let snapshots = Mutex::default();
        let before = snapshot_projects(&f.db).unwrap();
        let title_rows = "SELECT * FROM session_title ORDER BY session_id";
        let titles = all(&f.db, title_rows, []).unwrap();
        f.db.execute_batch("CREATE TEMP TRIGGER reject_parent BEFORE INSERT ON workspace_parent
            WHEN NEW.parent = 'Rejected' BEGIN SELECT RAISE(ABORT, 'parent blocked'); END").unwrap();
        writes.push(ProjectWrite::WorkspacesSetParent { name: "Next".into(), parent: "Rejected".into() });
        let error = change_projects(&f.db, Some(&f.dir.0), &snapshots, writes, false).err().unwrap();
        assert_eq!(error.to_string(), "parent blocked");
        assert_eq!(snapshot_projects(&f.db).unwrap(), before);
        assert_eq!(all(&f.db, title_rows, []).unwrap(), titles);
        let snapshots = snapshots.lock().unwrap();
        assert!(snapshots.snapshots.is_empty());
        assert!(snapshots.images.is_empty());
    }

    #[test]
    fn project_change_applies_in_order_and_undo_restores_titles() {
        let (f, writes) = project_change_fixture();
        let snapshots = Mutex::default();
        let before = snapshot_projects(&f.db).unwrap();
        let old_image = f.index()["sidebarIcons"]["workspace"]["Work"]["value"].as_str().unwrap().to_owned();
        let title_rows = "SELECT * FROM session_title ORDER BY session_id";
        let titles = all(&f.db, title_rows, []).unwrap();
        let change = change_projects(&f.db, Some(&f.dir.0), &snapshots, writes, false).unwrap();
        assert_eq!(change.index["projectMeta"]["workspace"]["Next"]["description"], "Updated");
        assert_eq!(change.index["groupParents"]["Child"], "Other");
        assert_eq!(change.index["workspaceParents"]["Next"], "New outer");
        assert_eq!(change.index["sidebarIcons"]["workspace"]["Next"]["type"], "image");
        assert_ne!(change.index["sidebarIcons"]["workspace"]["Next"]["value"], old_image);
        assert_eq!(f.session(1)["space"], "Next");
        assert_eq!(f.session(1)["userGroup"], "Child");
        assert_eq!(f.session(1)["deckTitle"], "Last edit");
        assert_eq!(f.session(2)["deckTitle"], "New title");
        let snapshots = snapshots.lock().unwrap();
        assert!(snapshots.images.contains(&old_image));
        assert!(change.prune_images);
        assert_eq!(change.scope_renames, vec![("workspace", "Work".into(), "Next".into())]);
        restore_projects(&f.db, &snapshots.get(&change.id).unwrap()).unwrap();
        assert_eq!(snapshot_projects(&f.db).unwrap(), before);
        assert_eq!(all(&f.db, title_rows, []).unwrap(), titles);
    }

    #[test]
    fn project_change_merges_unindexed_group_members_before_indexed_placements() {
        let f = Fixture::new();
        f.short();
        save_group(&f.db, &id(1), Some("Source")).unwrap();
        save_group(&f.db, &id(2), Some("Source")).unwrap();
        assert_eq!(f.row(2), Value::Null);
        f.db.execute_batch("CREATE TEMP TABLE placement_order (session_id TEXT);
            CREATE TEMP TRIGGER track_placement AFTER INSERT ON session_group WHEN NEW.name = 'Target'
            BEGIN INSERT INTO placement_order VALUES (NEW.session_id); END").unwrap();
        let writes = serde_json::from_value(json!([
            {"write": "groups_delete", "group": "Source", "ids": [id(1)], "merge_target": "Target"},
            {"write": "sessions_place", "placements": [{"id": id(1), "space": "", "group": "Target"}]}
        ])).unwrap();
        change_projects(&f.db, None, &Mutex::default(), writes, false).unwrap();
        assert_eq!(all(&f.db, "SELECT session_id FROM placement_order ORDER BY rowid", []).unwrap(),
            vec![json!({"session_id": id(2)}), json!({"session_id": id(1)})]);
        assert_eq!(snapshot_projects(&f.db).unwrap()["session_group"], json!([
            {"session_id": id(1), "name": "Target"}, {"session_id": id(2), "name": "Target"},
        ]));
    }

    #[test]
    fn projects_snapshot_restore_round_trip() {
        let f = Fixture::new();
        f.short();
        save_organization(&f.db, &id(1), &json!({"pinned": false, "space": "Work", "tags": []})).unwrap();
        save_group(&f.db, &id(1), Some("Child")).unwrap();
        save_workspace(&f.db, Some("Root"), Some("Work")).unwrap();
        save_workspace_parent(&f.db, "Work", "Outer").unwrap();
        save_group_parent(&f.db, "Child", Some("Root")).unwrap();
        save_project_meta(&f.db, "chat", &id(1), "Chat", None, None).unwrap();
        save_project_meta(&f.db, "workspace", "Work", "Workspace", None, Some(i64::MAX)).unwrap();
        save_sidebar_icon(&f.db, &f.dir.0, "group", "Child", Some(json!({"type": "icon", "value": "folder", "color": "blue"})), None).unwrap();
        let before = snapshot_projects(&f.db).unwrap();
        assert_eq!(f.index()["projectMeta"]["chat"][id(1)], json!({"description": "Chat"}));

        delete_group(&f.db, &json!([id(1)]), "Child").unwrap();
        delete_workspace(&f.db, "Work").unwrap();
        save_project_meta(&f.db, "chat", &id(1), "", None, None).unwrap();
        assert_eq!(f.index()["projectMeta"]["chat"], json!({}));
        f.db.execute("INSERT INTO session_org VALUES (?, 0, 'New', '[]')", [id(2)]).unwrap();
        save_organization(&f.db, &id(1), &json!({"pinned": true, "space": "New", "tags": ["keep"]})).unwrap();
        let edited = snapshot_projects(&f.db).unwrap();
        let mut invalid = before.clone();
        invalid["group_parent"] = json!([{"name": "Child", "parent": "Root"}, {"name": "Root", "parent": "Child"}]);
        assert!(restore_projects(&f.db, &invalid).is_err());
        assert_eq!(snapshot_projects(&f.db).unwrap(), edited);
        restore_projects(&f.db, &before).unwrap();
        assert_eq!(snapshot_projects(&f.db).unwrap(), before);
        assert_eq!(f.session(1)["pinned"], true);
        assert_eq!(f.session(1)["tags"], json!(["keep"]));
    }

    #[test]
    fn projects_migration_preserves_version_eight_data() {
        let f = Fixture::new();
        f.short();
        save_organization(&f.db, &id(1), &json!({"pinned": true, "space": "Work", "tags": ["keep"]})).unwrap();
        save_workspace(&f.db, Some("Root"), Some("Work")).unwrap();
        let before = f.index();
        f.db.execute_batch("DROP TABLE group_parent; DROP TABLE project_meta; PRAGMA user_version = 8").unwrap();
        let path = f.dir.0.join("nested/deck.db");
        let migrated = open_index(path.to_str().unwrap()).unwrap();
        assert_eq!(list_index(&migrated).unwrap(), before);
        assert_eq!(all(&migrated, "PRAGMA user_version", []).unwrap()[0]["user_version"], 10);
    }

    // indexer.check.js:338-352: 1 assertions ported.
    #[test]
    fn linked_transcript_stays_incremental() {
        let f = Fixture::new();
        f.write(1, &f.user("first", "2026-01-01T00:00:00Z"));
        f.sync(1);
        let other = f.dir.0.join("other/p");
        fs::create_dir_all(&other).unwrap();
        let link = other.join(format!("{}.jsonl", id(1))).to_string_lossy().into_owned();
        fs::hard_link(f.file(1), &link).unwrap();
        let block = "/frugal code\nGoal: Ship it\nNext step: Test";
        f.append(1, &line(json!({"type": "assistant", "timestamp": "2026-01-02T00:00:00Z",
            "message": {"stop_reason": "end_turn", "content": [{"type": "text", "text": format!("Next:\n```\n{block}\n```")}]}})));
        let mut live = Vec::new();
        assert!(sync_file(&f.db, &link, Some(&mut live)).unwrap());
        assert!(live.iter().any(|h| h["prompt"] == block));
        assert_eq!(f.row(1)["file"], f.file(1));
        assert!(!f.sync(1));
        scan(&f.db, &[f.dir.0.join("other").to_string_lossy().into_owned(), f.dir.0.join("projects").to_string_lossy().into_owned()], |_, _| {}).unwrap();
        assert_eq!(f.row(1)["file"], f.file(1));

        // A separate file with the same session id is rebuilt without replaying its handoffs.
        fs::remove_file(&link).unwrap();
        fs::copy(f.file(1), &link).unwrap();
        live.clear();
        sync_file(&f.db, &link, Some(&mut live)).unwrap();
        assert!(live.is_empty());
        assert_eq!(f.row(1)["file"], link);
    }

    #[test]
    fn live_end_turn_reports_prompt_and_context() {
        let f = Fixture::new();
        let file = f.dir.0.join("projects/p/00000000-0000-4000-8000-0000000000aa.jsonl");
        let file = file.to_str().unwrap();
        let reply = |stop, text| line(json!({"type": "assistant", "cwd": f.cwd, "timestamp": "2026-05-01T00:00:00Z",
            "message": {"stop_reason": stop, "usage": {"input_tokens": 5, "cache_read_input_tokens": 160000}, "content": [{"type": "text", "text": text}]}}));
        let block = "/frugal code\nGoal: Ship it\nNext step: Test";
        fs::write(file, f.user("go", "2026-05-01T00:00:00Z") + &reply("end_turn", block)).unwrap();
        sync_file(&f.db, file, None).unwrap();
        let mut live = Vec::new();
        fs::OpenOptions::new().append(true).open(file).unwrap().write_all(
            (reply("tool_use", block) + &reply("end_turn", "no block") + &reply("end_turn", &format!("Done.\n{block}"))).as_bytes()).unwrap();
        sync_file(&f.db, file, Some(&mut live)).unwrap();
        let id = "00000000-0000-4000-8000-0000000000aa";
        assert_eq!(live, vec![json!({"id": id, "prompt": null}), json!({"id": id, "prompt": null}), json!({"id": id, "prompt": block, "tokens": 160005})]);
    }

    #[test]
    fn live_compact_boundary_reports_one_event_per_compaction() {
        let f = Fixture::new();
        let boundary = |trigger, is_sidechain| line(json!({
            "type": "system", "subtype": "compact_boundary", "content": "Conversation compacted",
            "isSidechain": is_sidechain, "compactMetadata": {"trigger": trigger, "preTokens": 160005}
        }));
        let summary = line(json!({
            "type": "user", "isCompactSummary": true, "isVisibleInTranscriptOnly": true,
            "message": {"role": "user", "content": "Previous context"}
        }));
        f.write(1, &(f.user("go", "2026-05-01T00:00:00Z") + &boundary("manual", false) + &summary));
        f.sync(1);

        let file = f.file(1);
        let mut live = Vec::new();
        assert!(!sync_file(&f.db, &file, Some(&mut live)).unwrap());
        assert!(live.is_empty());

        f.append(1, &(boundary("auto", false) + &summary + &boundary("auto", true)));
        assert!(sync_file(&f.db, &file, Some(&mut live)).unwrap());
        assert_eq!(live, vec![json!({"id": id(1), "compacted": true})]);

        live.clear();
        f.append(1, &(boundary("manual", false) + &summary));
        assert!(sync_file(&f.db, &file, Some(&mut live)).unwrap());
        assert_eq!(live, vec![json!({"id": id(1), "compacted": true})]);
    }

    const PLAIN: &str = "Goal: Ship the deck\nDone: indexed sessions\nPending: link chats to roots";
    const AT: &str = "2026-02-01T00:00:00Z";
    fn emission(session_id: &str, hash: &str, goal: &str, at: &str) -> Value {
        json!({"session_id": session_id, "hash": hash, "goal": goal, "at": at})
    }
    fn origin(emissions: &[Value]) -> PickOrigin { pick_origin("now", &json!("h1"), &json!("g1"), AT, emissions) }
    fn picked(parent: Option<&str>, candidates: &[&str]) -> PickOrigin {
        PickOrigin { parent: parent.map(str::to_owned), candidates: candidates.iter().map(|s| (*s).to_owned()).collect() }
    }

    // handoff.check.js:4-7: 2 assertions ported.
    #[test]
    fn non_text_is_not_handoff() {
        let _dir = TempDir::new();
        assert_eq!(handoff_block(&Value::Null), None);
        assert_eq!(handoff_block(&json!(42)), None);
    }

    // handoff.check.js:8-13: 2 assertions ported.
    #[test]
    fn fenced_handoff_with_frugal_line() {
        let _dir = TempDir::new();
        let fenced = ["Opening words.", "<command-name>/frugal</command-name>", "```", "Goal: Ship the deck", "Done: indexed sessions", "Pending: link chats to roots", "```", "coda"].join("\n");
        assert_eq!(handoff_block(&json!(fenced)), handoff_block(&json!(PLAIN)));
        assert_eq!(handoff_block(&json!(PLAIN)).unwrap().goal, "Ship the deck");
    }

    // handoff.check.js:14-16: 1 assertions ported.
    #[test]
    fn pasted_content_cuts_following_words() {
        let _dir = TempDir::new();
        assert_eq!(handoff_block(&json!(format!("<pasted_content>\n{PLAIN}</pasted_content>\nand honestly the tests too"))), handoff_block(&json!(PLAIN)));
    }

    // handoff.check.js:17-19: 1 assertions ported.
    #[test]
    fn command_args_closes_on_last_line() {
        let _dir = TempDir::new();
        assert_eq!(handoff_block(&json!("<command-args>\n".to_owned() + &PLAIN.replace("link chats to roots", "link chats to roots</command-args>"))).unwrap().hash, handoff_block(&json!(PLAIN)).unwrap().hash);
    }

    #[test]
    fn done_label_may_carry_a_note() {
        assert!(handoff_block(&json!(PLAIN.replace("Done:", "Done (uncommitted, built):"))).is_some());
        assert_eq!(handoff_block(&json!(PLAIN.replace("Done:", "Done later"))), None);
    }

    // handoff.check.js:20-22: 1 assertions ported.
    #[test]
    fn crlf_handoff_survives() {
        let _dir = TempDir::new();
        assert_eq!(handoff_block(&json!(PLAIN.replace('\n', "\r\n"))), handoff_block(&json!(PLAIN)));
    }

    // handoff.check.js:23-28: 2 assertions ported.
    #[test]
    fn usage_lines_do_not_change_hash() {
        let _dir = TempDir::new();
        let with_usage = ["Goal: Ship the deck", "Usage: 12 tokens", "Done: indexed sessions", "Pending: link chats to roots"].join("\n");
        let other_usage = ["Goal: Ship the deck", "Done: indexed sessions", "Usage: 40 tokens", "Pending: link chats to roots", "Usage: more"].join("\n");
        assert_eq!(handoff_block(&json!(with_usage)).unwrap().hash, handoff_block(&json!(PLAIN)).unwrap().hash);
        assert_eq!(handoff_block(&json!(other_usage)).unwrap().hash, handoff_block(&json!(PLAIN)).unwrap().hash);
    }

    // handoff.check.js:29-31: 1 assertions ported.
    #[test]
    fn whitespace_and_indentation_do_not_change_hash() {
        let _dir = TempDir::new();
        assert_eq!(handoff_block(&json!(["  Goal:   Ship   the deck ", "\tDone:\t indexed sessions", "\t Pending: link chats to roots"].join("\n"))).unwrap().hash, handoff_block(&json!(PLAIN)).unwrap().hash);
    }

    // handoff.check.js:32-39: 2 assertions ported.
    #[test]
    fn done_and_pending_both_required() {
        let _dir = TempDir::new();
        assert_eq!(handoff_block(&json!(PLAIN.replace("Pending: link chats to roots", "Later: link chats to roots"))), None);
        assert_eq!(handoff_block(&json!("Goal: Ship the deck")), None);
    }

    // handoff.check.js:40-42: 1 assertions ported.
    #[test]
    fn unique_exact_emitter_is_parent() {
        let _dir = TempDir::new();
        assert_eq!(origin(&[emission("a", "zz", "g1", "2026-01-09T00:00:00Z"), emission("b", "h1", "g1", "2026-01-10T00:00:00Z")]), picked(Some("b"), &[]));
    }

    // handoff.check.js:43-45: 1 assertions ported.
    #[test]
    fn exact_beats_goal_match() {
        let _dir = TempDir::new();
        assert_eq!(origin(&[emission("a", "h1", "g1", "2026-01-05T00:00:00Z"), emission("b", "zz", "g1", "2026-01-09T00:00:00Z")]), picked(Some("a"), &[]));
    }

    // handoff.check.js:46-48: 1 assertions ported.
    #[test]
    fn goal_match_when_no_hash_matches() {
        let _dir = TempDir::new();
        assert_eq!(origin(&[emission("a", "zz", "g1", "2026-01-10T00:00:00Z")]), picked(Some("a"), &[]));
    }

    // handoff.check.js:49-51: 1 assertions ported.
    #[test]
    fn future_and_self_emissions_ignored() {
        let _dir = TempDir::new();
        assert_eq!(origin(&[emission("a", "h1", "g1", AT), emission("now", "h1", "g1", "2026-01-01T00:00:00Z")]), picked(None, &[]));
    }

    // handoff.check.js:52-54: 1 assertions ported.
    #[test]
    fn latest_goal_match_wins() {
        let _dir = TempDir::new();
        assert_eq!(origin(&[emission("a", "zz", "g1", "2026-01-02T00:00:00Z"), emission("b", "zz", "g1", "2026-01-08T00:00:00Z")]), picked(Some("b"), &[]));
    }

    // handoff.check.js:55-57: 1 assertions ported.
    #[test]
    fn tied_matches_are_ambiguous() {
        let _dir = TempDir::new();
        assert_eq!(origin(&[emission("a", "zz", "g1", "2026-01-08T00:00:00Z"), emission("b", "zz", "g1", "2026-01-08T00:00:00Z")]), picked(None, &["a", "b"]));
    }

    // handoff.check.js:58-61: 2 assertions ported.
    #[test]
    fn no_origin_pool() {
        let _dir = TempDir::new();
        assert_eq!(origin(&[emission("a", "h1", "g1", "2026-03-01T00:00:00Z")]), picked(None, &[]));
        assert_eq!(origin(&[]), picked(None, &[]));
    }

    // handoff.check.js:62-68: 5 assertions ported.
    #[test]
    fn next_block_through_fence_without_usage() {
        let _dir = TempDir::new();
        let reply = ["Done for now.", "```", "/frugal code", "Goal: Ship handoff", "Done:", "- indexer", "Pending:", "- UI", "Next step: Wire the bar", "Usage: 160k (80%)", "```", "Bye"].join("\r\n");
        assert_eq!(next_block(&json!(reply)).as_deref(), Some("/frugal code\nGoal: Ship handoff\nDone:\n- indexer\nPending:\n- UI\nNext step: Wire the bar"));
        assert_eq!(next_block(&json!(reply.replace("Next step: Wire the bar", ""))), None);
        assert_eq!(next_block(&json!(reply.replace("/frugal code", "frugal code"))), None);
        assert_eq!(next_block(&json!(reply.replace("/frugal code", "/frugality"))), None);
        assert_eq!(next_block(&Value::Null), None);
    }

    // handoff.check.js:69-75: 3 assertions ported.
    #[test]
    fn unfenced_last_frugal_wins_and_context_tokens() {
        let _dir = TempDir::new();
        assert_eq!(next_block(&json!("Run /frugal first.\n/frugal\nGoal: g\nNext step: n")).as_deref(), Some("/frugal\nGoal: g\nNext step: n"));
        assert_eq!(next_block(&json!("Run /frugale first.\n/frugale\nGoal: g\nNext step: n")).as_deref(), Some("/frugale\nGoal: g\nNext step: n"));
        assert_eq!(next_block(&json!("/frugale code\nGoal: g\nNext step: n")).as_deref(), Some("/frugale code\nGoal: g\nNext step: n"));
        assert_eq!(context_tokens(&json!({"input_tokens": 3, "cache_creation_input_tokens": 100, "cache_read_input_tokens": 150000, "output_tokens": 900})), 150103);
        assert_eq!(context_tokens(&Value::Null), 0);
    }

    #[test]
    fn sha1_node_vectors() {
        let _dir = TempDir::new();
        assert_eq!(sha1_hex(b""), "da39a3ee5e6b4b0d3255bfef95601890afd80709");
        assert_eq!(sha1_hex(b"abc"), "a9993e364706816aba3e25717850c26c9cd0d89d");
        assert_eq!(sha1_hex(&vec![b'a'; 1000]), "291e9a6c66994949b57ba5e650361e98fc36b1ba");
    }

    #[test]
    fn parsing_regressions_match_node() {
        let _dir = TempDir::new();
        assert_eq!(prompt_title(&json!("<x>Hello</x> <> <open")).as_deref(), Some("Hello <> <open"));
        assert_eq!(prompt_title(&json!("before\n Goal: indented\nDone: x")).as_deref(), Some("before Goal: indented Done: x"));
        assert_eq!(prompt_title(&json!("Goal:\n  Next line")).as_deref(), Some("Next line"));
        assert_eq!(prompt_title(&json!("Goal: <b>keep</b>")).as_deref(), Some("<b>keep</b>"));
        assert_eq!(prompt_title(&json!("<command-name>/x</command-name><command-args><b>keep</b></command-args>")).as_deref(), Some("/x <b>keep</b>"));
        assert_eq!(prompt_title(&json!("Goal:   \n")), None);
        assert_eq!(prompt_title(&json!("\u{feff} a \u{feff} b\u{85}c")).as_deref(), Some("a b\u{85}c"));
        assert_eq!(next_block(&json!("/frugal_more\nGoal: x\nNext step: y")), None);
        assert_eq!(next_block(&json!("/frugal\u{e9}\nGoal: x\nNext step: y")).as_deref(), Some("/frugal\u{e9}\nGoal: x\nNext step: y"));
        assert_eq!(handoff_block(&json!("Goal:Goal: x\nDone:\nPending:")), Some(HandoffBlock {
            hash: "58448cc8ed6355ea3c991d70ec09a00931b1a4ff".to_owned(), goal: "Goal: x".to_owned()
        }));
        assert_eq!(context_tokens(&json!({"input_tokens": 0.25, "cache_creation_input_tokens": 1.5, "cache_read_input_tokens": "3"})), json!(1.75));
        assert_eq!(clean_organization(&json!({"pinned": true, "space": "  ", "tags": [" a ", "#a", "A", "# b", "##", "B"]})),
            Some(json!({"pinned": true, "space": null, "tags": ["A", " b", "B"]})));
        assert_eq!(origin(&[emission("z", "h1", "g1", "2026-01-08T00:00:00Z"), emission("a", "h1", "g1", "2026-01-08T00:00:00Z"),
            emission("z", "h1", "g1", "2026-01-08T00:00:00Z")]), picked(None, &["z", "a"]));
        assert_eq!(prompt_title(&json!("\u{1f600}".repeat(61))).unwrap(), "\u{1f600}".repeat(60));
    }

    #[test]
    fn listing_shape_truthiness_and_ambiguity_regressions() {
        let f = Fixture::new();
        f.write(1, &f.user("original", "2026-01-01T00:00:00Z"));
        f.sync(1);
        assert_eq!(f.index(), json!({"sidebarIcons": {"workspace": {}, "group": {}}, "workspaces": {}, "workspaceParents": {}, "groupParents": {},
            "projectMeta": {"workspace": {}, "group": {}, "chat": {}}, "modelWorkspaces": 0, "ambiguous": [], "modelJoins": 0,
            "sessions": [{"id": id(1), "file": f.file(1), "cwd": f.cwd, "title": "original", "deckTitle": null, "lastAt": "2026-01-01T00:00:00Z",
                "startedAt": "2026-01-01T00:00:00Z", "turns": 1, "missing": false, "pinned": false, "space": null, "tags": [], "topic": null,
                "userGroup": null, "noGroup": false, "autoTitle": null, "customTitle": null, "aiTitle": null, "firstPrompt": "original", "summary": null, "codeTitle": "original",
                "archivedAt": null, "archived": false, "stored": false, "deck": false, "parentId": null, "chatId": id(1)}]}));
        for value in [Value::Null, json!(false), json!(0), json!("")] {
            f.append(1, &f.user_extra("count", "2026-01-02T00:00:00Z", json!({"toolUseResult": value, "isMeta": value, "isSidechain": value})));
        }
        f.append(1, &f.user_extra("skip", "2026-01-03T00:00:00Z", json!({"isSidechain": "yes"})));
        f.append(1, &f.user_extra("skip", "2026-01-03T00:00:00Z", json!({"isMeta": []})));
        f.sync(1);
        assert_eq!(f.row(1)["turns"], 5);
        f.joined();
        f.write(8, &fs::read_to_string(f.file(9)).unwrap());
        f.sync(8);
        let info = |n| { let s = f.session(n); json!({"id": s["id"], "title": s["title"], "cwd": s["cwd"], "lastAt": s["lastAt"]}) };
        let ambiguous = f.index()["ambiguous"].clone();
        let child = ambiguous.as_array().unwrap().iter().find(|s| s["id"] == id(10)).unwrap();
        assert_eq!(child, &json!({"id": id(10), "title": "Fix the deck", "cwd": f.cwd, "lastAt": "2026-04-03T00:00:00.000Z", "candidates": [info(9), info(8)]}));
        assert_eq!(f.session(10)["parentId"], Value::Null);
        assert_eq!(f.session(10)["chatId"], id(10));
        f.db.execute("UPDATE sessions SET entrypoint = 'sdk-cli' WHERE id = ?", [id(8)]).unwrap();
        assert_eq!(f.session(10)["parentId"], id(9));
        assert_eq!(f.index()["ambiguous"], json!([]));
        let mut last = None;
        save_link(&f.db, &id(10), None, &mut last).unwrap();
        assert_eq!(f.session(10)["parentId"], Value::Null);
        assert_eq!(folder_key(&f.dir.0.join("projects/../")), folder_key(&f.dir.0));
        assert_eq!(folder_key(&std::env::temp_dir().join(".")), folder_key(&std::env::temp_dir()));
    }

    #[test]
    fn failed_writes_roll_back_and_errors_surface() {
        let f = Fixture::new();
        f.short();
        save_group(&f.db, &id(1), Some("Group")).unwrap();
        save_workspace(&f.db, Some("Group"), Some("Old")).unwrap();
        save_organization(&f.db, &id(1), &json!({"pinned": true, "space": "Old", "tags": ["keep"]})).unwrap();
        save_workspace_parent(&f.db, "Old", "Parent").unwrap();
        let before = f.index();
        f.db.execute_batch("CREATE TEMP TRIGGER fail_rename BEFORE UPDATE ON workspace_parent BEGIN SELECT RAISE(ABORT, 'rename blocked'); END").unwrap();
        assert!(rename_workspace(&f.db, "Old", "New").unwrap_err().to_string().contains("rename blocked"));
        assert_eq!(f.index(), before);
        assert!(f.db.is_autocommit());
        f.db.execute_batch("DROP TRIGGER fail_rename; CREATE TEMP TRIGGER fail_place BEFORE INSERT ON session_org BEGIN SELECT RAISE(ABORT, 'place blocked'); END").unwrap();
        assert!(delete_group(&f.db, &json!([id(1)]), "Group").unwrap_err().to_string().contains("place blocked"));
        assert_eq!(f.index(), before);
        assert!(f.db.is_autocommit());
        assert!(sync_file(&f.db, &f.file("missing"), None).is_err());
        assert_eq!(f.index(), before);
        f.db.execute("UPDATE session_org SET tags = 'not JSON' WHERE session_id = ?", [id(1)]).unwrap();
        assert!(list_index(&f.db).is_err());
    }

    #[test]
    fn chunk_boundaries_and_scan_batches() {
        let f = Fixture::new();
        let file = f.dir.0.join("chunks");
        fs::write(&file, "x".repeat(CHUNK - 1) + "\u{e9}\npartial").unwrap();
        let mut lines = Vec::new();
        let open = |at| { let mut reader = fs::File::open(&file).unwrap(); reader.seek(SeekFrom::Start(at)).unwrap(); reader };
        let offset = read_lines(open(0), 0, |line| lines.push(line.to_owned())).unwrap();
        assert_eq!(offset, CHUNK as u64 + 2);
        assert_eq!(lines, vec!["x".repeat(CHUNK - 1) + "\u{e9}"]);
        fs::OpenOptions::new().append(true).open(&file).unwrap().write_all(b" done\n").unwrap();
        lines.clear();
        assert_eq!(read_lines(open(offset), offset, |line| lines.push(line.to_owned())).unwrap(), fs::metadata(&file).unwrap().len());
        assert_eq!(lines, vec!["partial done"]);
        for n in 0..=BATCH { f.write(n, &f.user("batch", "2026-01-01T00:00:00Z")); }
        let root = f.dir.0.join("projects").to_string_lossy().into_owned();
        let nested = f.dir.0.join("projects/p/subagents");
        fs::create_dir(&nested).unwrap();
        fs::write(nested.join("ignored.jsonl"), f.user("ignored", "2026-01-01T00:00:00Z")).unwrap();
        fs::write(f.dir.0.join("projects/ignored.jsonl"), f.user("ignored", "2026-01-01T00:00:00Z")).unwrap();
        let mut batches = Vec::new();
        scan(&f.db, &[root.clone(), root.clone()], |done, total| batches.push((done, total))).unwrap();
        assert_eq!(batches, vec![(0, BATCH + 1), (BATCH, BATCH + 1), (BATCH + 1, BATCH + 1)]);
        assert_eq!(all(&f.db, "SELECT id, file FROM sessions", []).unwrap().len(), BATCH + 1);
        assert_eq!(f.row(0)["turns"], 1);
        batches.clear();
        scan(&f.db, &[root], |done, total| batches.push((done, total))).unwrap();
        assert_eq!(batches, vec![(0, BATCH + 1), (BATCH, BATCH + 1), (BATCH + 1, BATCH + 1)]);
    }

    #[test]
    fn startup_skips_unchanged_files_but_indexes_same_size_rewrites() {
        let f = Fixture::new();
        let at = "2026-11-05T00:00:00Z";
        f.write(1, &f.user("first", at));
        let root = f.dir.0.join("projects").to_string_lossy().into_owned();
        assert!(scan(&f.db, std::slice::from_ref(&root), |_, _| {}).unwrap());
        assert!(!scan(&f.db, std::slice::from_ref(&root), |_, _| {}).unwrap());
        f.write(1, &f.user("later", at));
        let file = fs::OpenOptions::new().write(true).open(f.file(1)).unwrap();
        file.set_modified(SystemTime::now() + Duration::from_secs(2)).unwrap();
        assert!(scan(&f.db, std::slice::from_ref(&root), |_, _| {}).unwrap());
        assert_eq!(f.session(1)["title"], "later");
        assert!(search_text(&f.db, "first").unwrap().is_empty());
        assert!(!scan(&f.db, &[root], |_, _| {}).unwrap());
    }

    #[test]
    fn sidebar_age_keeps_full_chains_and_open_or_organized_chats() {
        let known = json!({"sessions": [
            {"id":"recent", "chatId":"chain", "lastAt":"2026-11-29"},
            {"id":"chain", "chatId":"chain", "lastAt":"2026-11-11"},
            {"id":"pinned", "chatId":"pinned", "lastAt":"2026-11-11", "pinned":true},
            {"id":"open", "chatId":"open", "lastAt":"2026-11-11"},
            {"id":"spaced", "chatId":"spaced", "lastAt":"2026-11-11", "space":"Work"},
            {"id":"tagged", "chatId":"tagged", "lastAt":"2026-11-11", "tags":["ref"]},
            {"id":"grouped", "chatId":"grouped", "lastAt":"2026-11-11", "userGroup":"Kuraka"},
            {"id":"older", "chatId":"older", "lastAt":"2026-11-11"}
        ]});
        let ids = |since| {
            sidebar(&known, since, |id| id == "open")["sessions"].as_array().unwrap().iter().map(|s| s["id"].clone()).collect::<Vec<_>>()
        };
        assert_eq!(ids(Some("2026-11-24")), ["recent", "chain", "pinned", "open", "spaced", "tagged", "grouped"]);
        assert_eq!(ids(None), ["recent", "chain", "pinned", "open", "spaced", "tagged", "grouped", "older"]);
    }

    #[test]
    fn sidebar_caps_spare_chats_with_a_topic() {
        let loose = (0..SIDEBAR_LIMIT + 10).map(|i| json!({"id": format!("l{i}"), "chatId": format!("l{i}"), "lastAt": "2026-11-29"}));
        let topic = (0..PER_GROUP + 5).map(|i| json!({"id": format!("t{i}"), "chatId": format!("t{i}"), "lastAt": "2026-11-11", "topic": "Kuraka", "cwd": "C:\\k"}));
        let known = json!({"sessions": loose.chain(topic).collect::<Vec<_>>()});
        let ids: Vec<String> = sidebar(&known, None, |_| false)["sessions"].as_array().unwrap().iter().map(|s| s["id"].as_str().unwrap().to_owned()).collect();
        assert_eq!(ids.iter().filter(|id| id.starts_with('t')).count(), PER_GROUP + 5, "every chat of a topic lists");
        assert_eq!(ids.iter().filter(|id| id.starts_with('l')).count(), SIDEBAR_LIMIT, "chats without a topic stay capped");
    }

    #[test]
    fn migration_reindexes_sessions_preserving_user_tables() {
        let f = Fixture::new();
        f.short();
        save_organization(&f.db, &id(1), &json!({"pinned": true, "space": "Work", "tags": ["keep"]})).unwrap();
        save_workspace(&f.db, Some("Manual"), Some("Work")).unwrap();
        save_workspace_parent(&f.db, "Work", "Root").unwrap();
        let mut last = None;
        save_link(&f.db, &id(1), None, &mut last).unwrap();
        f.db.execute_batch("DROP TABLE sessions; CREATE TABLE sessions (id TEXT PRIMARY KEY); INSERT INTO sessions VALUES ('legacy'); PRAGMA user_version = 0").unwrap();
        let file = f.dir.0.join("nested/deck.db");
        f.db.close().unwrap();
        let db = open_index(file.to_str().unwrap()).unwrap();
        assert!(all(&db, "SELECT id, file FROM sessions", []).unwrap().is_empty());
        assert_eq!(all(&db, "PRAGMA user_version", []).unwrap()[0]["user_version"], 10);
        assert_eq!(all(&db, "SELECT session_id, pinned, space, tags FROM session_org", []).unwrap(),
            vec![json!({"session_id": id(1), "pinned": 1, "space": "Work", "tags": "[\"keep\"]"})]);
        assert_eq!(all(&db, "SELECT session_id, name FROM session_group", []).unwrap(), vec![json!({"session_id": id(1), "name": "Manual"})]);
        assert_eq!(all(&db, "SELECT session_id, parent_id FROM session_links", []).unwrap(), vec![json!({"session_id": id(1), "parent_id": null})]);
        assert_eq!(list_index(&db).unwrap()["workspaces"], json!({"Manual": "Work"}));
        assert_eq!(list_index(&db).unwrap()["workspaceParents"], json!({"Work": "Root"}));
        db.close().unwrap();
    }

    #[test]
    fn undo_is_independent_and_restores_previous_override() {
        let f = Fixture::new();
        let other = Fixture::new();
        f.joined();
        other.joined();
        let (mut last, mut other_last) = (None, None);
        assert!(!undo_last_link(&f.db, &mut last).unwrap());
        f.db.execute("INSERT INTO session_links (session_id, parent_id, origin) VALUES (?, NULL, 'model')", [id(11)]).unwrap();
        save_link(&f.db, &id(11), Some(&id(10)), &mut last).unwrap();
        save_link(&other.db, &id(10), None, &mut other_last).unwrap();
        assert!(undo_last_link(&f.db, &mut last).unwrap());
        assert_eq!(f.session(11)["parentId"], Value::Null);
        assert_eq!(f.index()["modelJoins"], 1);
        assert_eq!(other.session(10)["parentId"], Value::Null);
        assert!(!undo_last_link(&f.db, &mut last).unwrap());
        assert!(undo_last_link(&other.db, &mut other_last).unwrap());
        assert_eq!(other.session(10)["parentId"], id(9));
    }
    #[test]
    fn sidebar_keeps_newest_organized_live_and_whole_chats() {
        let mut sessions: Vec<Value> = (0..530).map(|i| {
            let group = if i < 500 { "x" } else { "y" };
            json!({"id": format!("s{i}"), "chatId": format!("s{i}"), "topic": if i < 500 { json!(group) } else { Value::Null }, "cwd": group, "pinned": false, "space": null, "tags": []})
        }).collect();
        sessions[525]["pinned"] = json!(true);
        sessions[526]["tags"] = json!(["t"]);
        sessions[528]["chatId"] = json!("s500");
        sessions[510]["chatId"] = json!("s529");
        let out = sidebar(&json!({"indexing": false, "sessions": sessions}), None, |id| id == "s527");
        let ids: Vec<&str> = out["sessions"].as_array().unwrap().iter().map(|s| s["id"].as_str().unwrap()).collect();
        let dropped = ["s520", "s521", "s522", "s523", "s524"];
        assert_eq!(ids.len(), 525);
        assert!(dropped.iter().all(|id| !ids.contains(id)));
        assert_eq!(out["indexing"], false);
    }

    #[test]
    fn archive_copy_keeps_deleted_transcripts_and_archived_leave_the_sidebar() {
        let f = Fixture::new();
        let home = &f.dir.0;
        let roots = [home.join("projects"), archive::mirror(home, &home.join("projects")).unwrap()].map(|r| r.to_string_lossy().into_owned());
        f.write(1, &f.user("hello", "2026-01-01T00:00:00Z"));
        scan(&f.db, &roots, |_, _| {}).unwrap();
        let live = f.session(1);
        assert_eq!(live["stored"], false);
        assert!(archive::copy(home, Path::new(&f.file(1)), Duration::ZERO).unwrap());
        fs::remove_file(f.file(1)).unwrap();
        scan(&f.db, &roots, |_, _| {}).unwrap();
        let stored = f.session(1);
        assert_eq!((&stored["stored"], &stored["title"], &stored["lastAt"]), (&json!(true), &live["title"], &live["lastAt"]));
        archive::restore(home, Path::new(stored["file"].as_str().unwrap())).unwrap();
        f.append(1, &f.user("again", "2026-01-02T00:00:00Z"));
        scan(&f.db, &roots, |_, _| {}).unwrap();
        let back = f.session(1);
        assert_eq!((&back["stored"], &back["lastAt"]), (&json!(false), &json!("2026-01-02T00:00:00Z")));
        assert_eq!(Path::new(back["file"].as_str().unwrap()), Path::new(&f.file(1)));
        assert!(save_archived(&f.db, &json!([id(1)]), true).unwrap());
        assert_eq!(f.session(1)["archived"], true);
        assert!(sidebar(&f.index(), None, |_| false)["sessions"].as_array().unwrap().is_empty());
        assert_eq!(sidebar(&f.index(), None, |s| s == id(1))["sessions"].as_array().unwrap().len(), 1, "open stays");
        assert!(save_archived(&f.db, &json!([id(1)]), false).unwrap());
        assert_eq!(f.session(1)["archived"], false);
        assert!(!save_archived(&f.db, &json!(["x"]), true).unwrap());
        f.write(2, &f.user_extra("gone", "2026-01-03T00:00:00Z", json!({"cwd": Path::new(&f.cwd).join("deck-test-removed-worktree")})));
        f.sync(2);
        assert!(f.listed().contains(&json!(id(2))), "a removed folder still lists");
        assert_eq!(f.session(2)["missing"], true);
        assert_eq!(f.session(1)["missing"], false);
        assert!(archivable(&f.db).unwrap().contains(&f.file(2)), "still copied");
    }

    #[test]
    fn workspaces_follow_space_topic_then_folder_and_parents() {
        let index = json!({"workspaces": {"Plan": "Deck", r"c:\work": "Folder"}, "workspaceParents": {"deck": "Root", "ROOT": "Top", "loop": "Loop"}});
        assert_eq!(workspaces_of(&index, &Value::Null, Some("plan"), r"C:\Work"), ["Deck", "Root", "Top"]);
        assert_eq!(workspaces_of(&index, &Value::Null, Some("other"), r"C:\Work"), ["Folder"]);
        assert_eq!(workspaces_of(&index, &Value::Null, None, r"C:\Work"), ["Folder"]);
        assert_eq!(workspaces_of(&index, &json!("Own"), Some("plan"), r"C:\Work"), ["Own"]);
        assert!(workspaces_of(&index, &json!(""), Some("plan"), r"C:\Work").is_empty(), "an empty space is not null");
        assert_eq!(workspaces_of(&index, &json!("loop"), None, "x").len(), 50, "a parent cycle stops at 50");
    }

    #[test]
    fn chat_place_reads_every_session_of_the_chat() {
        let index = json!({"sessions": [
            {"id": "new", "chatId": "c", "topic": null, "userGroup": null, "space": null},
            {"id": "old", "chatId": "c", "topic": "Auto", "userGroup": null, "space": "Work"},
            {"id": "first", "chatId": "c", "topic": "Auto", "userGroup": "Mine", "space": null},
            {"id": "other", "chatId": "o", "topic": "Else", "userGroup": null, "space": null},
        ]});
        assert_eq!(chat_place(&index, "new"), (Some("Mine".into()), json!("Work")));
        assert_eq!(chat_place(&index, "other"), (Some("Else".into()), Value::Null));
        assert_eq!(chat_place(&index, "missing"), (None, Value::Null));
    }

    #[test]
    fn message_search_needs_every_word_and_forgets_removed_sessions() {
        let f = Fixture::new();
        let root = f.dir.0.join("projects").to_string_lossy().into_owned();
        let reply = line(json!({"type": "assistant", "timestamp": "2026-01-01T00:00:01Z", "message": {"content": [{"type": "text", "text": "Refreshed the Windows icon cache"}, {"type": "tool_use", "name": "secretword"}]}}));
        f.write(1, &format!("{}{reply}", f.user("El ícono de la barra está mal", "2026-01-01T00:00:00Z")));
        f.write(2, &f.user_extra("icono secretword", "2026-01-01T00:00:00Z", json!({"isMeta": true})));
        scan(&f.db, &[root.clone()], |_, _| {}).unwrap();
        let find = |query: &str| { let mut ids = search_text(&f.db, query).unwrap(); ids.sort(); ids };
        assert_eq!(find("ICONO barra"), [id(1)]);
        assert_eq!(find("icon cach"), [id(1)], "words from different messages, as prefixes");
        assert!(find("secretword").is_empty(), "tool calls and meta lines are not indexed");
        assert!(find("icono nada").is_empty());
        assert!(find("\" a -").is_empty(), "no searchable word finds nothing");
        f.append(1, &f.user("windows otra vez", "2026-01-02T00:00:00Z"));
        scan(&f.db, &[root.clone()], |_, _| {}).unwrap();
        assert_eq!(find("otra icono"), [id(1)], "appended lines join the session's text");
        fs::remove_file(f.file(1)).unwrap();
        scan(&f.db, &[root], |_, _| {}).unwrap();
        assert!(find("icono").is_empty());
    }

    #[test]
    fn summary_first_real_prompt_and_tools_are_indexed() {
        let f = Fixture::new();
        let tools = line(json!({"type": "assistant", "timestamp": "2026-01-01T00:00:01Z", "message": {"content": [
            {"type": "tool_use", "name": "Edit", "input": {"file_path": "C:\\work\\deck\\src\\app.js"}}, {"type": "tool_use", "name": "Bash", "input": {"command": "ls"}},
            {"type": "tool_use", "name": "Edit", "input": {"file_path": "C:\\work\\deck\\src\\app.js"}}]}}));
        let side = line(json!({"type": "assistant", "isSidechain": true, "message": {"content": [{"type": "tool_use", "name": "Task", "input": {}}]}}));
        f.write(1, &format!("{}{}{}{tools}{side}", line(json!({"type": "summary", "summary": "  Login   fix ", "leafUuid": "x"})),
            f.user("/clear", "2026-01-01T00:00:00Z"), f.user("fix the **login** in C:\\work\\deck\\src\\app.js", "2026-01-01T00:00:00Z")));
        f.sync(1);
        let row = f.row(1);
        assert_eq!((row["summary"].as_str(), row["code_title"].as_str()), (Some("Login fix"), Some("fix the login in app.js")));
        let used = all(&f.db, "SELECT tool, path FROM session_tools ORDER BY tool", []).unwrap();
        assert_eq!(used, vec![json!({"tool": "Bash", "path": ""}), json!({"tool": "Edit", "path": "C:\\work\\deck\\src\\app.js"})]);
        assert_eq!(f.session(1)["codeTitle"], "fix the login in app.js");
        f.write(1, &f.user("short", "2026-02-01T00:00:00Z"));
        f.sync(1);
        assert!(all(&f.db, "SELECT * FROM session_tools", []).unwrap().is_empty(), "a rebuilt session forgets the tools it no longer has");
        f.write(1, &f.user("short", "2026-02-01T00:00:00Z"));
        fs::remove_file(f.file(1)).unwrap();
        f.scan();
        assert!(all(&f.db, "SELECT * FROM session_tools", []).unwrap().is_empty());
    }

    #[test]
    fn version_six_index_gains_columns_and_rereads_without_losing_user_data() {
        let f = Fixture::new();
        f.write(1, &(line(json!({"type": "summary", "summary": "Kept"})) + &f.user("hello there", "2026-01-01T00:00:00Z")));
        f.sync(1);
        save_group(&f.db, &id(1), Some("Manual")).unwrap();
        f.db.execute_batch("ALTER TABLE sessions DROP COLUMN summary; ALTER TABLE sessions DROP COLUMN code_title; DROP TABLE session_tools; DROP TABLE session_vocab; PRAGMA user_version = 6").unwrap();
        let file = f.dir.0.join("nested/deck.db");
        f.db.close().unwrap();
        let db = open_index(file.to_str().unwrap()).unwrap();
        assert_eq!(all(&db, "PRAGMA user_version", []).unwrap()[0]["user_version"], 10);
        assert_eq!(all(&db, "SELECT mtime, summary, code_title FROM sessions", []).unwrap(), vec![json!({"mtime": null, "summary": null, "code_title": null})]);
        assert_eq!(all(&db, "SELECT session_id, name FROM session_group", []).unwrap(), vec![json!({"session_id": id(1), "name": "Manual"})]);
        assert_eq!(list_sessions(&db).unwrap().len(), 1, "the cached session shows while it is read again");
        scan(&db, &[f.dir.0.join("projects").to_string_lossy().into_owned()], |_, _| {}).unwrap();
        assert_eq!(all(&db, "SELECT summary, code_title FROM sessions", []).unwrap(), vec![json!({"summary": "Kept", "code_title": "hello there"})]);
        assert_eq!(all(&db, "SELECT COUNT(*) AS n FROM session_text", []).unwrap()[0]["n"], 1, "the message index is not doubled");
        assert!(all(&db, "SELECT term FROM session_vocab", []).unwrap().iter().any(|row| row["term"] == "hello"));
    }

    #[test]
    fn find_ranks_filters_and_forgives_typos() {
        let f = Fixture::new();
        let edit = |path: &str| line(json!({"type": "assistant", "timestamp": "2026-03-01T00:00:01Z", "message": {"content": [{"type": "tool_use", "name": "Edit", "input": {"file_path": path}}]}}));
        f.write(1, &(f.user("billing invoice invoice invoice", "2026-03-01T00:00:00Z") + &edit("C:\\work\\deck\\src\\billing.rs")));
        f.write(2, &f.user(&format!("{} invoice {}", "lorem ipsum dolor sit amet ".repeat(8), "consectetur adipiscing ".repeat(8)), "2026-06-01T00:00:00Z"));
        f.write(3, &f.user("gardening notes about tomatoes", "2026-04-01T00:00:00Z"));
        f.scan();
        let sessions = list_sessions(&f.db).unwrap();
        let find = |query: &str| find_text(&f.db, &sessions, query, &[]).unwrap().iter().map(|r| r["id"].as_str().unwrap().to_owned()).collect::<Vec<_>>();
        let ranked = find_text(&f.db, &sessions, "invoice", &[]).unwrap();
        assert_eq!(ranked.iter().map(|r| r["id"].clone()).collect::<Vec<_>>(), [json!(id(1)), json!(id(2))], "the denser message ranks first");
        assert!(ranked[0]["snippet"].as_str().unwrap().contains("invoice"));
        assert_eq!(find("tomato"), [id(3)], "a prefix finds the word");
        assert_eq!(find("invoise"), [id(1), id(2)], "a typo finds the closest words");
        assert_eq!(find("nvoic"), [id(1), id(2)], "so does the middle of a word");
        assert!(find("zzzzqq").is_empty());
        assert_eq!(find("invoice tool:edit"), [id(1)]);
        assert_eq!(find("tool:EDIT"), [id(1)]);
        assert_eq!(find("file:src/billing.rs"), [id(1)]);
        assert_eq!(find("invoice file:SRC\\BILLING"), [id(1)]);
        assert!(find("file:nothing.rs").is_empty());
        assert_eq!(find("invoice after:2026-05-01"), [id(2)]);
        assert_eq!(find("invoice before:2026-05-01"), [id(1)]);
        assert_eq!(find("after:2026-03-15 before:2026-05-01"), [id(3)], "filters alone list the chats that pass");
        assert_eq!(find("invoice folder:nowhere"), Vec::<String>::new());
        let home = Path::new(&f.cwd).file_name().unwrap().to_string_lossy().to_lowercase();
        assert_eq!(find(&format!("tomato folder:{home}")), [id(3)]);
        assert!(find("").is_empty() && find("folder:").is_empty());
        let accounts = [json!({"id": "main", "name": "Main account", "configDir": f.dir.0.to_string_lossy()}), json!({"id": "other", "name": "Other", "configDir": "X:\\nowhere"})];
        let by = |query: &str| find_text(&f.db, &sessions, query, &accounts).unwrap().len();
        assert_eq!((by("account:main"), by("account:MAIN tomato"), by("account:other"), by("account:nobody")), (3, 1, 0, 0));
    }

    #[test]
    fn joins_with_several_origins_go_to_the_latest_one() {
        let f = Fixture::new();
        f.joined();
        f.write(8, &fs::read_to_string(f.file(9)).unwrap());
        f.sync(8);
        assert!(f.index()["ambiguous"].as_array().unwrap().iter().any(|s| s["id"] == id(10)), "two origins that ended together stay for Claude");
        f.append(8, &f.user("a later turn", "2026-04-01T12:00:00Z"));
        f.sync(8);
        assert_eq!(f.session(10)["parentId"], id(8));
        assert!(!f.index()["ambiguous"].as_array().unwrap().iter().any(|s| s["id"] == id(10)));
    }
}
