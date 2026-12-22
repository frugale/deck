// A session's transcript as readable messages, and the sessions a chat went through before it: the history shown
// above a resumed chat in same-tab mode. Reads the same files index.rs indexes, archive copies included.

use flate2::read::GzDecoder;
use rusqlite::OptionalExtension;
use serde_json::{json, Value};
use std::collections::{HashMap, HashSet};
use std::fs::File;
use std::hash::{DefaultHasher, Hash, Hasher};
use std::io::{BufRead, BufReader, Read, Seek, SeekFrom};
use std::path::{Path, PathBuf};
use crate::{archive, index};

type Result<T> = std::result::Result<T, Box<dyn std::error::Error>>;

// The input that says most about a tool call, first match wins; a path shows as its file name.
const TOOL_ARGS: [&str; 8] = ["file_path", "path", "notebook_path", "command", "pattern", "url", "query", "description"];
// Blocks the harness and the hooks add around what the person typed.
const NOISE: [&str; 5] = ["system-reminder", "user-prompt-submit-hook", "local-command-caveat", "local-command-stdout", "local-command-stderr"];
const TOOL_LINE: usize = 80;

fn short(text: &str, max: usize) -> String {
    let line = text.split_whitespace().collect::<Vec<_>>().join(" ");
    if line.chars().count() <= max { line } else { format!("{}…", line.chars().take(max).collect::<String>()) }
}

fn tool_line(block: &Value) -> String {
    let name = block["name"].as_str().unwrap_or("Tool");
    let found = TOOL_ARGS.iter().find_map(|key| block["input"][*key].as_str().filter(|arg| !arg.trim().is_empty()).map(|arg| (*key, arg)));
    match found {
        Some((key, arg)) if key.ends_with("path") => format!("{name} {}", arg.rsplit(['/', '\\']).next().unwrap_or(arg)),
        Some((_, arg)) => format!("{name}: {}", short(arg, TOOL_LINE)),
        None => name.to_owned(),
    }
}

fn user_text(text: &str) -> String {
    if let Some(name) = index::find_between(text, "<command-name>", "</command-name>") {
        let args = index::find_between(text, "<command-args>", "</command-args>").unwrap_or("");
        return index::trim(&format!("{name} {args}")).to_owned();
    }
    let mut text = text.to_owned();
    for tag in NOISE {
        let (open, close) = (format!("<{tag}>"), format!("</{tag}>"));
        while let Some(start) = text.find(&open) {
            match text[start..].find(&close) {
                Some(end) => text.replace_range(start..start + end + close.len(), ""),
                None => text.truncate(start),
            }
        }
    }
    index::trim(&text).to_owned()
}

// The harness escapes the text it wraps in tags; `&amp;` goes last so `&amp;lt;` stays `&lt;`.
pub(crate) fn unescape(text: &str) -> String {
    text.replace("&lt;", "<").replace("&gt;", ">").replace("&quot;", "\"").replace("&#39;", "'").replace("&amp;", "&")
}

// From the first open tag to the last close tag, so a body that mentions the tag itself stays whole.
fn tag_body<'a>(text: &'a str, name: &str) -> Option<&'a str> {
    let open = format!("<{name}>");
    let start = text.find(&open)? + open.len();
    let end = text.rfind(&format!("</{name}>"))?;
    text.get(start..end)
}

fn field(text: &str, name: &str) -> String {
    index::find_between(text, &format!("<{name}>"), &format!("</{name}>")).map(|value| unescape(index::trim(value))).unwrap_or_default()
}

// A user record the harness wrote, not the person: what it stands for as {role: "event", kind, title, status, text}.
// `bash-output` is only a step to the command it answers. Anything the person typed returns None.
fn event_of(text: &str) -> Option<Value> {
    let text = text.trim_start();
    if text.starts_with("<task-notification>") {
        let note = tag_body(text, "task-notification").unwrap_or(text);
        let body = ["result", "event", "note"].iter().find_map(|name| tag_body(note, name)).map(|body| unescape(index::trim(body))).unwrap_or_default();
        return Some(json!({"kind": "task", "id": field(note, "task-id"), "status": field(note, "status"), "title": field(note, "summary"), "text": body}));
    }
    if let Some(command) = tag_body(text, "bash-input").filter(|_| text.starts_with("<bash-input>")) {
        return Some(json!({"kind": "bash", "title": unescape(index::trim(command)), "text": ""}));
    }
    if text.starts_with("<bash-stdout>") || text.starts_with("<bash-stderr>") {
        let body = ["bash-stdout", "bash-stderr"].iter().map(|name| field(text, name)).filter(|part| !part.is_empty()).collect::<Vec<_>>().join("\n");
        return Some(json!({"kind": "bash-output", "title": "", "text": body}));
    }
    if text.starts_with("<local-command-stdout>") || text.starts_with("<local-command-stderr>") {
        let body = ["local-command-stdout", "local-command-stderr"].iter().map(|name| field(text, name)).filter(|part| !part.is_empty()).collect::<Vec<_>>().join("\n");
        // One short line is its own title; anything longer folds away.
        return Some(if body.lines().count() <= 1 && body.chars().count() <= 200 { json!({"kind": "command-output", "title": body, "text": ""}) } else { json!({"kind": "command-output", "title": "", "text": body}) });
    }
    if text.starts_with("[Request interrupted by user") {
        return Some(json!({"kind": "interrupt", "title": index::trim(text).trim_matches(['[', ']']), "text": ""}));
    }
    None
}

fn push(out: &mut Vec<Value>, record: &Value, mut message: Value) {
    message["time"] = record["timestamp"].clone();
    message["uuid"] = record["uuid"].clone();
    out.push(message);
}

fn push_user(out: &mut Vec<Value>, record: &Value, text: &str) {
    if let Some(mut event) = event_of(text) {
        if event["kind"] == "bash-output" {
            // The output belongs to the command just before it.
            if let Some(last) = out.last_mut().filter(|last| last["kind"] == "bash" && last["text"] == "") {
                last["text"] = event["text"].take();
                return;
            }
            if event["text"] == "" { return; }
            event["kind"] = json!("bash");
        }
        event["role"] = json!("event");
        return push(out, record, event);
    }
    let body = user_text(text);
    if body.is_empty() { return; }
    let mut message = json!({"role": "user", "text": body});
    if text.contains("<command-name>") { message["kind"] = json!("command"); }
    push(out, record, message);
}

// One message per text block and one line per tool call; thinking, tool results, sidechains and meta lines are left out.
fn record_messages(record: &Value, model: &mut Option<String>, out: &mut Vec<Value>) {
    let role = match record["type"].as_str() { Some("user") => "user", Some("assistant") => "assistant", _ => return };
    if ["isSidechain", "isMeta", "toolUseResult", "isCompactSummary"].iter().any(|key| index::truthy(&record[*key])) { return; }
    if record["message"]["model"] == "<synthetic>" { return; }
    if role == "assistant" && model.is_none() { *model = record["message"]["model"].as_str().map(str::to_owned); }
    let mut add = |role: &str, text: &str| {
        if role == "user" { return push_user(out, record, text); }
        let text = index::trim(text);
        if !text.is_empty() { push(out, record, json!({"role": role, "text": text})); }
    };
    match &record["message"]["content"] {
        Value::String(text) => add(role, text),
        Value::Array(blocks) => for block in blocks {
            match block["type"].as_str() {
                Some("text") => add(role, block["text"].as_str().unwrap_or_default()),
                Some("tool_use") if role == "assistant" => add("tool", &tool_line(block)),
                _ => {}
            }
        },
        _ => {}
    }
}

// Reads up to `limit` messages; the model is the first one an assistant line names. The tokens are the ones Claude wrote:
// each block of an answer repeats the answer's count under the same id, so the last one stands for it.
fn read_transcript(reader: impl Read, limit: usize) -> (Vec<Value>, Option<String>, u64) {
    let mut messages = Vec::new();
    let mut model = None;
    let mut wrote = HashMap::new();
    for line in BufReader::new(reader).split(b'\n').map_while(|line| line.ok()) {
        if messages.len() >= limit { break; }
        let Ok(record) = serde_json::from_slice::<Value>(&line) else { continue };
        let answer = &record["message"];
        if let (Some(id), Some(tokens), false) = (answer["id"].as_str(), answer["usage"]["output_tokens"].as_u64(), index::truthy(&record["isSidechain"])) {
            wrote.insert(id.to_owned(), tokens);
        }
        record_messages(&record, &mut model, &mut messages);
    }
    messages.truncate(limit);
    (messages, model, wrote.values().sum())
}

#[derive(serde::Serialize)]
pub struct Transcript {
    path: String,
    archived: bool,
    model: Option<String>,
    tokens: u64,
    messages: Vec<Value>,
}

// The file that holds a session's transcript, and whether it is an archive copy.
fn session_path(id: &str) -> Result<(PathBuf, bool)> {
    let file: Option<String> = index::open_read()?.query_row("SELECT file FROM sessions WHERE id = ?", [id], |row| row.get(0)).optional()?;
    let missing = || crate::i18n::t("error.transcript-missing", &[]);
    let file = PathBuf::from(file.ok_or_else(missing)?);
    let home = PathBuf::from(std::env::var_os("USERPROFILE").ok_or_else(|| crate::i18n::t("error.no-user-folder", &[]))?);
    // Claude Code may have deleted the transcript since the index read it; its archive copy still holds it.
    let path = if file.exists() { file } else { archive::copy_path(&home, &file).filter(|copy| copy.exists()).ok_or_else(missing)? };
    let archived = archive::is_copy(&path.to_string_lossy());
    Ok((path, archived))
}

fn load(id: &str, limit: usize) -> Result<Transcript> {
    let (path, archived) = session_path(id)?;
    let source = File::open(&path)?;
    let (messages, model, tokens) = if archived { read_transcript(GzDecoder::new(source), limit) } else { read_transcript(source, limit) };
    Ok(Transcript { path: path.to_string_lossy().into_owned(), archived, model, tokens, messages })
}

// The session's messages, with the path of the file they came from. A limit of 1 reads only the opening prompt.
#[tauri::command]
pub async fn session_transcript(id: String, limit: Option<usize>) -> std::result::Result<Transcript, String> {
    tauri::async_runtime::spawn_blocking(move || load(&id, limit.unwrap_or(usize::MAX)).map_err(|e| e.to_string()))
        .await.map_err(|e| e.to_string())?
}

// The run of tool calls that ends the log: how many of each, in first-seen order, and when it began.
#[derive(Debug, serde::Deserialize, serde::Serialize)]
struct ToolRun {
    counts: Vec<(String, usize)>,
    total: usize,
    time: Value,
}

// Where the last read stopped. `bash` marks a command at the end of the log that still waits for its output.
#[derive(Debug, serde::Deserialize, serde::Serialize)]
pub struct TranscriptCursor {
    offset: u64,
    sig: String,
    tools: Option<ToolRun>,
    bash: bool,
}

#[derive(Debug, serde::Serialize)]
pub struct TranscriptDelta {
    cursor: TranscriptCursor,
    reset: bool,
    replace: bool,
    messages: Vec<Value>,
}

// A hash of the 4 KB before `offset`.
// frugal: an edit of the same length before the last 4 KB is not noticed; every record carries its folder, id and time, so real rewrites change the tail.
fn tail_sig(file: &mut File, offset: u64) -> std::io::Result<String> {
    let start = offset.saturating_sub(4096);
    file.seek(SeekFrom::Start(start))?;
    let mut tail = Vec::new();
    file.take(offset - start).read_to_end(&mut tail)?;
    let mut hasher = DefaultHasher::new();
    tail.hash(&mut hasher);
    Ok(format!("{:016x}", hasher.finish()))
}

// Adds the messages of each line to `out` and returns the bytes consumed. A last line without its newline
// counts only once it parses, so one still being written is read again.
fn read_lines(reader: impl Read, out: &mut Vec<Value>) -> u64 {
    let mut reader = BufReader::new(reader);
    let mut line = Vec::new();
    let mut consumed = 0;
    while let Ok(read @ 1..) = reader.read_until(b'\n', &mut line) {
        match serde_json::from_slice::<Value>(&line) {
            Ok(record) => record_messages(&record, &mut None, out),
            Err(_) if !line.ends_with(b"\n") => break,
            Err(_) => {}
        }
        consumed += read as u64;
        line.clear();
    }
    consumed
}

// The name the page's `toolParts` reads off a tool line: /^([A-Za-z][\w.-]*)(?::?\s+|$)/.
fn tool_name(text: &str) -> Option<&str> {
    let end = text.find(|c: char| !(c.is_ascii_alphanumeric() || "_.-".contains(c))).unwrap_or(text.len());
    let (name, rest) = text.split_at(end);
    let space = |c: char| (c.is_whitespace() && c != '\u{85}') || c == '\u{feff}';
    let ends = rest.is_empty() || rest.strip_prefix(':').unwrap_or(rest).starts_with(space);
    (ends && name.starts_with(|c: char| c.is_ascii_alphabetic())).then_some(name)
}

// Folds every run of tool messages into one. `open` comes in as the run that ended the log and leaves as the one
// that ends it now; true means the first row continues the incoming run.
fn fold_tools(messages: Vec<Value>, open: &mut Option<ToolRun>) -> (Vec<Value>, bool) {
    if messages.is_empty() { return (messages, false); }
    let replace = open.is_some() && messages[0]["role"] == "tool";
    if !replace { *open = None; }
    let row = |run: &ToolRun| json!({"role": "tools", "counts": run.counts, "total": run.total, "time": run.time});
    let mut rows = Vec::new();
    for message in messages {
        if message["role"] != "tool" {
            if let Some(run) = open.take() { rows.push(row(&run)); }
            rows.push(message);
            continue;
        }
        let run = open.get_or_insert_with(|| ToolRun { counts: Vec::new(), total: 0, time: message["time"].clone() });
        run.total += 1;
        let Some(name) = tool_name(message["text"].as_str().unwrap_or_default()) else { continue };
        match run.counts.iter_mut().find(|entry| entry.0 == name) {
            Some(entry) => entry.1 += 1,
            None => run.counts.push((name.to_owned(), 1)),
        }
    }
    if let Some(run) = open { rows.push(row(run)); }
    (rows, replace)
}

// What was appended since the cursor, or the whole log when there is no cursor to resume from. None: nothing changed.
fn transcript_delta(path: &Path, archived: bool, cursor: Option<TranscriptCursor>) -> Result<Option<TranscriptDelta>> {
    let mut file = File::open(path)?;
    let len = file.metadata()?.len();
    let mut previous = None;
    if let Some(cursor) = cursor {
        // A rewritten or truncated transcript needs a fresh copy.
        if len >= cursor.offset && tail_sig(&mut file, cursor.offset)? == cursor.sig {
            if len == cursor.offset { return Ok(None); }
            // An open command takes its output into its own message, and a gzip copy can't be resumed: both read it all.
            if !cursor.bash && !archived { previous = Some(cursor); }
        }
    }
    let reset = previous.is_none();
    let (from, mut tools, bash) = previous.map_or((0, None, false), |cursor| (cursor.offset, cursor.tools, cursor.bash));
    file.seek(SeekFrom::Start(from))?;
    let mut messages = Vec::new();
    // Up to the length measured above, so the offset and the content agree while the file grows.
    let source = (&mut file).take(len - from);
    let offset = if archived {
        read_lines(GzDecoder::new(source), &mut messages);
        len
    } else {
        from + read_lines(source, &mut messages)
    };
    let bash = messages.last().map_or(bash, |last| last["kind"] == "bash" && last["text"] == "");
    let (messages, replace) = fold_tools(messages, &mut tools);
    let cursor = TranscriptCursor { offset, sig: tail_sig(&mut file, offset)?, tools, bash };
    Ok(Some(TranscriptDelta { cursor, reset, replace, messages }))
}

#[tauri::command]
pub async fn session_transcript_delta(id: String, cursor: Option<TranscriptCursor>) -> std::result::Result<Option<TranscriptDelta>, String> {
    tauri::async_runtime::spawn_blocking(move || session_path(&id)
        .and_then(|(path, archived)| transcript_delta(&path, archived, cursor)).map_err(|e| e.to_string()))
        .await.map_err(|e| e.to_string())?
}

// The sessions before this one, oldest first, by the same links the sidebar joins chats with.
fn ancestors<E>(id: &str, mut parent_of: impl FnMut(&str) -> std::result::Result<Option<String>, E>) -> std::result::Result<Vec<String>, E> {
    let mut seen = HashSet::from([id.to_owned()]);
    let mut chain = Vec::new();
    let mut at = id;
    while let Some(parent) = parent_of(at)?.filter(|parent| seen.insert(parent.clone())) {
        chain.push(parent);
        at = chain.last().unwrap();
    }
    chain.reverse();
    Ok(chain)
}

#[tauri::command]
pub async fn sessions_chain(id: String) -> std::result::Result<Vec<String>, String> {
    tauri::async_runtime::spawn_blocking(move || {
        index::open_read().and_then(|db| {
            let tx = db.unchecked_transaction()?;
            ancestors(&id, |at| index::session_parent(&tx, at))
        }).map_err(|e| e.to_string())
    }).await.map_err(|e| e.to_string())?
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::HashMap;

    const TRANSCRIPT: &str = r#"
{"type":"user","uuid":"u1","timestamp":"2026-01-01T10:00:00Z","message":{"role":"user","content":"Fix the <b>login</b> page\n<system-reminder>hook noise</system-reminder>"}}
{"type":"attachment","uuid":"a0","attachment":{"type":"hook_success"}}
{"type":"assistant","uuid":"a1","timestamp":"2026-01-01T10:00:01Z","message":{"id":"m1","usage":{"output_tokens":30},"model":"claude-opus-4","content":[{"type":"thinking","thinking":"hmm"},{"type":"text","text":"Reading it first."},{"type":"tool_use","name":"Edit","input":{"file_path":"C:\\app\\src\\app.js","old_string":"a"}}]}}
{"type":"user","uuid":"u2","toolUseResult":{"stdout":"x"},"message":{"content":[{"type":"tool_result","content":"edited"}]}}
{"type":"user","uuid":"u3","message":{"content":[{"type":"tool_result","content":"no marker"}]}}
{"type":"assistant","uuid":"a2","timestamp":"2026-01-01T10:00:02Z","message":{"id":"m1","usage":{"output_tokens":42},"model":"claude-opus-4","content":[{"type":"tool_use","name":"Bash","input":{"command":"git   push\norigin main"}}]}}
{"type":"user","uuid":"u4","isMeta":true,"message":{"content":"skill text"}}
{"type":"assistant","uuid":"a3","isSidechain":true,"message":{"id":"m2","usage":{"output_tokens":7},"content":[{"type":"text","text":"subagent"}]}}
{"type":"assistant","uuid":"a4","message":{"model":"<synthetic>","content":[{"type":"text","text":"No response requested."}]}}
{"type":"user","uuid":"u5","message":{"content":"<system-reminder>only noise</system-reminder>"}}
{"type":"user","uuid":"u6","message":{"content":"<command-message>frugal</command-message><command-name>/frugal</command-name><command-args>Goal: ship it</command-args>"}}
not json
{"type":"assistant","uuid":"a5","message":{"content":[{"type":"text","text":"Done."},{"type":"tool_use","name":"Task","input":{}}]}}
"#;

    #[test]
    fn transcript_keeps_the_conversation_and_collapses_tools() {
        let (messages, model, tokens) = read_transcript(TRANSCRIPT.as_bytes(), usize::MAX);
        let rows: Vec<_> = messages.iter().map(|m| (m["role"].as_str().unwrap(), m["text"].as_str().unwrap(), m["uuid"].as_str().unwrap())).collect();
        assert_eq!(rows, vec![
            ("user", "Fix the <b>login</b> page", "u1"),
            ("assistant", "Reading it first.", "a1"),
            ("tool", "Edit app.js", "a1"),
            ("tool", "Bash: git push origin main", "a2"),
            ("user", "/frugal Goal: ship it", "u6"),
            ("assistant", "Done.", "a5"),
            ("tool", "Task", "a5"),
        ]);
        assert_eq!(messages[0]["time"], "2026-01-01T10:00:00Z");
        assert_eq!(model.as_deref(), Some("claude-opus-4"));
        assert_eq!(tokens, 42);
        let (first, ..) = read_transcript(TRANSCRIPT.as_bytes(), 1);
        assert_eq!(first.len(), 1);
        assert_eq!(first[0]["uuid"], "u1");
    }

    #[test]
    fn transcript_turns_harness_records_into_events() {
        let lines = [
            json!({"type":"user","uuid":"t1","timestamp":"T1","message":{"content":"<task-notification>\n<task-id>ke3a5f5uw</task-id>\n<status>completed</status>\n<summary>MCP task ke3a5f5uw (plugin:frugal:accounts/delegate) completed.</summary>\n<result>check `cd src-tauri &amp;&amp; cargo test` &lt;ok&gt; &quot;x&quot; &#39;y&#39; &amp;lt;\n</result>\n</task-notification>\n<system-reminder>late</system-reminder>"}}),
            json!({"type":"user","uuid":"b1","message":{"content":"<bash-input> cargo test &amp;&amp; echo hi</bash-input>"}}),
            json!({"type":"user","uuid":"b2","message":{"content":"<bash-stdout>ok &lt;done&gt;</bash-stdout><bash-stderr>warn</bash-stderr>"}}),
            json!({"type":"user","uuid":"b3","message":{"content":"<bash-stdout></bash-stdout><bash-stderr></bash-stderr>"}}),
            json!({"type":"user","uuid":"o1","message":{"content":"<local-command-stdout>Set model to `claude-opus-5-5`</local-command-stdout>"}}),
            json!({"type":"user","uuid":"o2","message":{"content":"<local-command-stdout>one\ntwo</local-command-stdout>"}}),
            json!({"type":"user","uuid":"i1","message":{"content":[{"type":"text","text":"[Request interrupted by user for tool use]"}]}}),
            json!({"type":"user","uuid":"c1","message":{"content":"<command-message>model</command-message>\n<command-name>/model</command-name>\n<command-args>opus</command-args>"}}),
            json!({"type":"user","uuid":"p1","message":{"content":"Please explain the <task-notification> tag"}}),
        ].map(|line| line.to_string()).join("\n");
        let (messages, ..) = read_transcript(lines.as_bytes(), usize::MAX);
        let kinds: Vec<_> = messages.iter().map(|m| (m["role"].as_str().unwrap(), m["kind"].as_str().unwrap_or(""), m["uuid"].as_str().unwrap())).collect();
        assert_eq!(kinds, vec![
            ("event", "task", "t1"), ("event", "bash", "b1"), ("event", "command-output", "o1"), ("event", "command-output", "o2"),
            ("event", "interrupt", "i1"), ("user", "command", "c1"), ("user", "", "p1"),
        ]);
        let task = &messages[0];
        assert_eq!((task["id"].as_str(), task["status"].as_str()), (Some("ke3a5f5uw"), Some("completed")));
        assert_eq!(task["title"], "MCP task ke3a5f5uw (plugin:frugal:accounts/delegate) completed.");
        assert_eq!(task["text"], "check `cd src-tauri && cargo test` <ok> \"x\" 'y' &lt;");
        assert_eq!((messages[1]["title"].as_str(), messages[1]["text"].as_str()), (Some("cargo test && echo hi"), Some("ok <done>\nwarn")));
        assert_eq!((messages[2]["title"].as_str(), messages[2]["text"].as_str()), (Some("Set model to `claude-opus-5-5`"), Some("")));
        assert_eq!((messages[3]["title"].as_str(), messages[3]["text"].as_str()), (Some(""), Some("one\ntwo")));
        assert_eq!(messages[4]["title"], "Request interrupted by user for tool use");
        assert_eq!(messages[5]["text"], "/model opus");
        assert_eq!(messages[0]["time"], "T1");
    }

    // A transcript on disk and the rows a page holds after applying each delta to it, in order.
    struct Live {
        path: PathBuf,
        cursor: Option<TranscriptCursor>,
        rows: Vec<Value>,
    }

    impl Live {
        fn new(name: &str) -> Live {
            let path = std::env::temp_dir().join(format!("frugale-deck-{name}-{}.jsonl", std::process::id()));
            std::fs::write(&path, "").unwrap();
            Live { path, cursor: None, rows: Vec::new() }
        }

        fn append(&self, text: &str) {
            use std::io::Write;
            std::fs::OpenOptions::new().append(true).open(&self.path).unwrap().write_all(text.as_bytes()).unwrap();
        }

        fn poll(&mut self) -> Option<TranscriptDelta> {
            // Through JSON, as the page passes it back.
            let cursor = self.cursor.as_ref().map(|cursor| serde_json::from_value(serde_json::to_value(cursor).unwrap()).unwrap());
            let delta = transcript_delta(&self.path, false, cursor).unwrap();
            if let Some(delta) = &delta {
                if delta.reset { self.rows.clear(); }
                if delta.replace { self.rows.pop(); }
                self.rows.extend(delta.messages.clone());
                self.cursor = Some(serde_json::from_value(serde_json::to_value(&delta.cursor).unwrap()).unwrap());
            }
            let (messages, ..) = read_transcript(File::open(&self.path).unwrap(), usize::MAX);
            assert_eq!(self.rows, fold_tools(messages, &mut None).0);
            delta
        }
    }

    impl Drop for Live {
        fn drop(&mut self) { let _ = std::fs::remove_file(&self.path); }
    }

    fn said(text: &str) -> String {
        json!({"type":"assistant","message":{"content":[{"type":"text","text":text}]}}).to_string()
    }

    fn typed(text: &str) -> String {
        json!({"type":"user","message":{"content":text}}).to_string() + "\n"
    }

    fn called(time: &str, name: &str) -> String {
        json!({"type":"assistant","timestamp":time,"message":{"content":[{"type":"tool_use","name":name,"input":{}}]}}).to_string() + "\n"
    }

    fn result() -> String {
        json!({"type":"user","toolUseResult":{"stdout":"x"},"message":{"content":[{"type":"tool_result","content":"ok"}]}}).to_string() + "\n"
    }

    #[test]
    fn transcript_cursor_reads_only_what_was_appended() {
        let mut live = Live::new("append");
        live.append(&typed("Fix it"));
        assert!(live.poll().unwrap().reset);
        assert!(live.poll().is_none());

        live.append(&(said("Reading.") + "\n"));
        let next = live.poll().unwrap();
        assert!(!next.reset && !next.replace);
        assert_eq!(next.messages.len(), 1);

        let before = next.cursor.offset;
        live.append(&result());
        let next = live.poll().unwrap();
        assert!(!next.reset && next.messages.is_empty());
        assert!(next.cursor.offset > before);

        live.append(&called("T1", "Edit"));
        assert!(!live.poll().unwrap().replace);
        live.append(&result());
        assert!(live.poll().unwrap().cursor.tools.is_some());
        live.append(&(called("T2", "Bash") + &called("T3", "Edit")));
        let next = live.poll().unwrap();
        assert!(next.replace && !next.reset);
        assert_eq!(next.messages, vec![json!({"role":"tools","counts":[["Edit",2],["Bash",1]],"total":3,"time":"T1"})]);

        let line = said("Halved.") + "\n";
        live.append(&line[..20]);
        assert!(live.poll().unwrap().messages.is_empty());
        live.append(&line[20..]);
        assert_eq!(live.poll().unwrap().messages.len(), 1);

        live.append(&said("No newline yet."));
        assert_eq!(live.poll().unwrap().messages.len(), 1);
        live.append(&format!("\n{}\n", said("After it.")));
        let next = live.poll().unwrap();
        assert!(!next.reset);
        assert_eq!(next.messages.len(), 1);
        assert_eq!(next.messages[0]["text"], "After it.");
        assert_eq!(live.rows.len(), 6);
    }

    #[test]
    fn transcript_cursor_resets_for_command_output_and_rewrites() {
        let mut live = Live::new("reset");
        live.append(&typed("<bash-input>ls</bash-input>"));
        assert!(live.poll().unwrap().cursor.bash);
        live.append(&typed("<bash-stdout>a.txt</bash-stdout>"));
        let next = live.poll().unwrap();
        assert!(next.reset);
        assert_eq!(next.messages.len(), 1);
        assert_eq!(next.messages[0]["text"], "a.txt");

        std::fs::write(&live.path, typed("Short")).unwrap();
        assert!(live.poll().unwrap().reset);
        std::fs::write(&live.path, typed("A different and much longer prompt") + &typed("Another")).unwrap();
        let next = live.poll().unwrap();
        assert!(next.reset);
        assert_eq!(next.messages.len(), 2);

        let mut gzip = flate2::write::GzEncoder::new(File::create(&live.path).unwrap(), Default::default());
        std::io::Write::write_all(&mut gzip, typed("Archived").as_bytes()).unwrap();
        gzip.finish().unwrap();
        let first = transcript_delta(&live.path, true, None).unwrap().unwrap();
        assert_eq!(first.messages[0]["text"], "Archived");
        assert!(transcript_delta(&live.path, true, Some(first.cursor)).unwrap().is_none());
    }

    #[test]
    fn transcript_tool_names_match_the_page() {
        for (text, name) in [("Edit app.js", Some("Edit")), ("mcp__a-b.c: x", Some("mcp__a-b.c")), ("Task", Some("Task")), ("Bash:", None), ("1st x", None), ("(x)", None)] {
            assert_eq!(tool_name(text), name);
        }
    }

    #[test]
    fn transcript_chain_runs_oldest_first_and_stops_on_a_loop() {
        let parents: HashMap<String, String> = [("c", "b"), ("b", "a"), ("a", "c"), ("x", "y")].iter().map(|(k, v)| (k.to_string(), v.to_string())).collect();
        let chain = |id| ancestors(id, |at| Ok::<_, ()>(parents.get(at).cloned())).unwrap();
        assert_eq!(chain("c"), vec!["a", "b"]);
        assert_eq!(chain("y"), Vec::<String>::new());
        assert_eq!(chain("x"), vec!["y"]);
    }
}
