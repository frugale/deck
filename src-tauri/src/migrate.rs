// One-time move of the Deck's data and the plugin's store from the Frugal names to the Frugale names. It runs first thing in main(),
// before any data file is opened and before the webview exists.
// Every move is a rename inside one parent folder, so it never crosses a volume; nothing is copied or deleted, and nothing is
// overwritten: when both names exist both stay, it is logged, and the new one is used. A step that could not finish is logged
// and tried again at the next start; the marker file in the new data folder is written only when no step is waiting for a retry.
use crate::accounts::{read_strict, write_json, Accounts};
use crate::compat::{deck_dir, under};
use serde_json::Value;
use std::fs;
use std::path::{Path, PathBuf};

// The Deck's data and the plugin's data move under one root, ~/.frugale. The Deck's folder was ~/.frugal-deck, and for a while
// during the rename ~/.frugale-deck; the first one found wins.
const OLD_DECKS: [&str; 2] = [".frugal-deck", ".frugale-deck"];
const NEW_DECK: &str = ".frugale/deck";
const OLD_PLUGIN_DATA: &str = ".frugal";
const NEW_PLUGIN_DATA: &str = ".frugale/plugin";
const OLD_FOLDER: &str = "Frugal Deck";
const NEW_FOLDER: &str = "Frugale Deck";
// The WebView2 profile and Tauri's app folders carry the bundle identifier; the voice models live in a folder of the package name.
const APP_FOLDERS: [(&str, &str); 2] = [("frugal-deck", "frugale-deck"), ("hq.frugal.deck", "hq.frugale.deck")];
// Plugin ids and marketplace names, old to new. The plugin was `frugal@frugal` (a marketplace named frugal) and has also been
// recorded as `frugal@frugal-hq`; both become `frugale@frugale`, and the first one found wins.
const PLUGIN_IDS: [(&str, &str); 2] = [("frugal@frugal", "frugale@frugale"), ("frugal@frugal-hq", "frugale@frugale")];
const MARKETS: [(&str, &str); 2] = [("frugal", "frugale"), ("frugal-hq", "frugale")];
// The marketplace's GitHub repository, old to new.
const OLD_REPO: &str = "frugal-hq/frugal";
const NEW_REPO: &str = "Frugale/frugale";
const MARKER: &str = "migrated.json";
const LOG: &str = "migration.log";

pub struct Places {
    pub home: PathBuf,
    pub roaming: Option<PathBuf>,
    pub local: Option<PathBuf>,
    pub videos: Option<PathBuf>,
}

// Moves one folder with the plugin's projects.py, which also rewrites the chat folders in transcripts, .claude.json and deck.db.
type Mover<'a> = &'a dyn Fn(&Path, &Path) -> Result<Value, String>;

enum Step {
    // Moved or rewritten.
    Done(String),
    // Nothing to do, or both names exist and were left alone. An empty text is not logged.
    Skipped(String),
    // Not finished; the next start tries again.
    Retry(String),
}

#[derive(Default)]
struct Report {
    lines: Vec<String>,
    retry: bool,
}

impl Report {
    fn add(&mut self, name: &str, step: Step) {
        let (verb, text) = match step {
            Step::Done(text) => ("done", text),
            Step::Skipped(text) => ("skipped", text),
            Step::Retry(text) => { self.retry = true; ("retry", text) }
        };
        if !text.is_empty() { self.lines.push(format!("{name}: {verb}: {text}")); }
    }
}

fn shown(path: &Path) -> String { path.display().to_string() }

fn rename_once(old: &Path, new: &Path) -> Step {
    if !old.exists() { return Step::Skipped(String::new()); }
    if new.exists() { return Step::Skipped(format!("{} and {} both exist; both left, the new one is used", shown(old), shown(new))); }
    // Antivirus scanners can hold a folder for a moment.
    let mut result = fs::rename(old, new);
    for _ in 0..4 {
        if result.is_ok() { break; }
        std::thread::sleep(std::time::Duration::from_millis(250));
        result = fs::rename(old, new);
    }
    match result {
        Ok(()) => Step::Done(format!("{} -> {}", shown(old), shown(new))),
        Err(error) => Step::Retry(format!("{} could not be moved: {error}", shown(old))),
    }
}

// A stored absolute path with the renamed folders swapped in: the data folder and the plugin's cache and marketplace folders.
fn renamed_path(path: &str) -> String {
    let parts: Vec<&str> = path.split(['\\', '/']).collect();
    let separators: Vec<char> = path.chars().filter(|c| matches!(c, '\\' | '/')).collect();
    let mut out: Vec<String> = parts.iter().map(|part| (*part).to_owned()).collect();
    let market = |name: &str| MARKETS.iter().find(|(old, _)| *old == name).map(|(_, new)| *new);
    for i in 0..parts.len() {
        if OLD_DECKS.contains(&parts[i]) { out[i] = format!(".frugale{}deck", if i > 0 { separators[i - 1] } else { '\\' }); }
        if i >= 2 && parts[i - 2] == "plugins" {
            if parts[i - 1] == "marketplaces" { if let Some(new) = market(parts[i]) { out[i] = new.into(); } }
            if parts[i - 1] == "cache" {
                if let Some(new) = market(parts[i]) {
                    out[i] = new.into();
                    if parts.get(i + 1) == Some(&"frugal") { out[i + 1] = "frugale".into(); }
                }
            }
        }
    }
    let mut text = out[0].clone();
    for (separator, part) in separators.iter().zip(&out[1..]) { text.push(*separator); text.push_str(part); }
    text
}

// A stored path is only rewritten when the renamed one exists, or when neither does.
fn fixed_path(old: &str) -> Option<String> {
    let new = renamed_path(old);
    (new != old && (Path::new(&new).exists() || !Path::new(old).exists())).then_some(new)
}

// A path inside <home>\.frugal (either slash style, any letter case) at the same place under <home>\.frugale\plugin.
fn plugin_path(path: &str, home: &str) -> Option<String> {
    // Both replacements keep the byte length, so positions in the plain text are positions in the stored one.
    let plain = |text: &str| text.replace('\\', "/").to_ascii_lowercase();
    let prefix = format!("{}/{OLD_PLUGIN_DATA}", plain(home).trim_end_matches('/'));
    let rest = plain(path).strip_prefix(&prefix)?.to_owned();
    if !rest.is_empty() && !rest.starts_with('/') { return None; }
    let start = prefix.len() - OLD_PLUGIN_DATA.len();
    let (before, after) = (&path[..start], &path[prefix.len()..]);
    let separator = before.chars().last()?;
    Some(format!("{before}{}{after}", NEW_PLUGIN_DATA.replace('/', &separator.to_string())))
}

// The plugin's accounts.json keeps account folders as absolute paths; left as they are, the tools create ~/.frugal again.
fn plugin_paths(value: &mut Value, home: &str, changes: &mut Vec<String>) {
    match value {
        Value::Object(map) => map.values_mut().for_each(|value| plugin_paths(value, home, changes)),
        Value::Array(items) => items.iter_mut().for_each(|value| plugin_paths(value, home, changes)),
        Value::String(text) => {
            if let Some(new) = plugin_path(text, home) { changes.push(format!("{text} -> {new}")); *text = new; }
        }
        _ => {}
    }
}

// Renames the keys of `object` (old name -> new name) without overwriting; returns what was renamed.
fn rename_keys(object: Option<&mut Value>, names: &[(&str, &str)]) -> Vec<String> {
    let Some(map) = object.and_then(Value::as_object_mut) else { return Vec::new() };
    let mut done = Vec::new();
    for (old, new) in names {
        if map.contains_key(*new) || !map.contains_key(*old) { continue; }
        let value = map.shift_remove(*old).unwrap();
        map.insert((*new).to_owned(), value);
        done.push(format!("{old} -> {new}"));
    }
    done
}

// Points a marketplace entry that installs from the old GitHub repository (`repo`, or a github.com `url`) at the new one.
// Another repository, even one that starts with the same words, and a folder source stay as they are.
fn new_source(entry: &mut Value) -> bool {
    let Some(source) = entry.get_mut("source").and_then(Value::as_object_mut) else { return false };
    let mut changed = false;
    for key in ["repo", "url"] {
        let Some(text) = source.get(key).and_then(Value::as_str) else { continue };
        let Some(start) = text.to_ascii_lowercase().find(OLD_REPO) else { continue };
        let (before, after) = (&text[..start], &text[start + OLD_REPO.len()..]);
        let ours = (key == "repo" && before.is_empty() || key == "url" && before.to_ascii_lowercase().ends_with("github.com/"))
            && (after.is_empty() || after == ".git" || after.starts_with('/'));
        if ours {
            let new = format!("{before}{NEW_REPO}{after}");
            source.insert(key.to_owned(), new.into());
            changed = true;
        }
    }
    changed
}

// Reads a JSON file, lets `change` edit it, and writes it back atomically only when something changed.
fn edit_json(file: &Path, change: impl FnOnce(&mut Value) -> Vec<String>) -> Step {
    let mut value = match read_strict(file, Value::Null) {
        Ok(Value::Null) => return Step::Skipped(String::new()),
        Ok(value) => value,
        Err(error) => return Step::Skipped(format!("{} left as it is, it cannot be read: {error}", shown(file))),
    };
    let changes = change(&mut value);
    if changes.is_empty() { return Step::Skipped(String::new()); }
    match write_json(file, &value) {
        Ok(()) => Step::Done(format!("{}: {}", shown(file), changes.join(", "))),
        Err(error) => Step::Retry(format!("{} could not be written: {error}", shown(file))),
    }
}

fn move_app_folders(places: &Places, report: &mut Report) {
    for (parent, name) in [(&places.roaming, "APPDATA"), (&places.local, "LOCALAPPDATA")] {
        let Some(parent) = parent else { continue };
        for (old, new) in APP_FOLDERS {
            report.add(&format!("%{name}%\\{old}"), rename_once(&parent.join(old), &parent.join(new)));
        }
    }
}

// The plugin's cache and marketplace folders inside the Deck's store, then the two JSON files that list them.
fn migrate_store(home: &Path, report: &mut Report) {
    let deck = deck_dir(home);
    let plugins = deck.join("store").join("plugins");
    if !plugins.is_dir() { return; }
    for (old, new) in MARKETS {
        let (source, target) = (plugins.join("cache").join(old).join("frugal"), plugins.join("cache").join(new).join("frugale"));
        if source.exists() && !target.exists() { let _ = fs::create_dir_all(target.parent().unwrap()); }
        report.add("store cache", rename_once(&source, &target));
        // Only an empty folder goes; remove_dir fails on anything else.
        let _ = fs::remove_dir(plugins.join("cache").join(old));
        report.add("store marketplace", rename_once(&plugins.join("marketplaces").join(old), &plugins.join("marketplaces").join(new)));
    }
    report.add("installed_plugins.json", edit_json(&plugins.join("installed_plugins.json"), |registry| {
        let mut changes = rename_keys(registry.get_mut("plugins"), &PLUGIN_IDS);
        for entries in registry.get_mut("plugins").and_then(Value::as_object_mut).into_iter().flat_map(|map| map.values_mut()) {
            for entry in entries.as_array_mut().into_iter().flatten() {
                if let Some(new) = entry["installPath"].as_str().and_then(fixed_path) { entry["installPath"] = new.into(); changes.push("installPath".into()); }
            }
        }
        changes.dedup();
        changes
    }));
    report.add("known_marketplaces.json", edit_json(&plugins.join("known_marketplaces.json"), |known| {
        let mut changes = rename_keys(Some(&mut *known), &MARKETS);
        for entry in known.as_object_mut().into_iter().flat_map(|map| map.values_mut()) {
            if let Some(new) = entry["installLocation"].as_str().and_then(fixed_path) { entry["installLocation"] = new.into(); changes.push("installLocation".into()); }
            if new_source(entry) { changes.push(format!("source {OLD_REPO} -> {NEW_REPO}")); }
        }
        changes.dedup();
        changes
    }));
}

// enabledPlugins and the marketplace list of one settings.json; every other key stays as it is.
fn rename_in_settings(settings: &mut Value) -> Vec<String> {
    let mut changes = rename_keys(settings.get_mut("enabledPlugins"), &PLUGIN_IDS);
    changes.extend(rename_keys(settings.get_mut("extraKnownMarketplaces"), &MARKETS));
    for entry in settings.get_mut("extraKnownMarketplaces").and_then(Value::as_object_mut).into_iter().flat_map(|map| map.values_mut()) {
        if new_source(entry) { changes.push(format!("source {OLD_REPO} -> {NEW_REPO}")); }
    }
    changes
}

// Claude Code keeps a plugin's data in plugins/data/<plugin>-<marketplace>, and `inline` for one loaded with --plugin-dir.
const PLUGIN_DATA: [(&str, &str); 3] = [("frugal-inline", "frugale-inline"), ("frugal-frugal", "frugale-frugale"), ("frugal-frugal-hq", "frugale-frugale")];

// The settings and plugin data of every Claude account the Deck knows, and of the Deck's own store.
fn migrate_settings(home: &Path, report: &mut Report) {
    let accounts = Accounts::new(home.to_owned(), home.join(".codex"));
    let mut folders = vec![deck_dir(home).join("store")];
    folders.extend(accounts.claude_accounts().iter().filter_map(|account| account["configDir"].as_str().map(PathBuf::from)));
    folders.dedup();
    for folder in folders {
        report.add("settings.json", edit_json(&folder.join("settings.json"), rename_in_settings));
        let data = folder.join("plugins").join("data");
        for (old, new) in PLUGIN_DATA { report.add("plugin data", rename_once(&data.join(old), &data.join(new))); }
    }
}

// Why projects.py did not move a folder. A refusal says it in `error`; a move it gave up on (a file in use, say) leaves
// `blockers` empty and says it in the failed `items`.
fn refusal(answer: &Value) -> String {
    if let Some(error) = answer["error"].as_str() { return error.to_owned(); }
    let failed: Vec<String> = answer["items"].as_array().into_iter().flatten().filter(|item| item["status"] == "failed")
        .map(|item| format!("{}: {}", item["app"].as_str().unwrap_or("?"), item["error"].as_str().unwrap_or("failed"))).collect();
    if failed.is_empty() { answer.to_string() } else { failed.join("; ") }
}

fn projects_folder(places: &Places, mover: Mover) -> Step {
    let (old, new) = (places.home.join(OLD_FOLDER), places.home.join(NEW_FOLDER));
    if !old.exists() { return Step::Skipped(String::new()); }
    if new.exists() { return Step::Skipped(format!("{} and {} both exist; both left, the new one is used", shown(&old), shown(&new))); }
    match mover(&old, &new) {
        Ok(answer) if answer["ok"] == true && new.is_dir() => Step::Done(format!("{} -> {}, chat folders rewritten by the plugin's projects.py", shown(&old), shown(&new))),
        // A refusal (an app or terminal is inside the folder) or a rolled back move.
        Ok(answer) => Step::Retry(format!("the plugin did not move {}: {}", shown(&old), refusal(&answer))),
        Err(error) => Step::Skipped(format!("{} stays where it is, projects.py could not run: {error}", shown(&old))),
    }
}

// Videos\Frugal Deck, when the recorder saves there (no folder saved means it did, by default).
fn recordings(places: &Places) -> Step {
    let Some(videos) = &places.videos else { return Step::Skipped(String::new()) };
    let (old, new) = (videos.join(OLD_FOLDER), videos.join(NEW_FOLDER));
    if !old.is_dir() { return Step::Skipped(String::new()); }
    let file = deck_dir(&places.home).join("recorder.json");
    let saved = crate::recorder::saved_folder(&file);
    if saved.as_ref().is_some_and(|folder| !folder.starts_with(&old)) {
        return Step::Skipped(format!("{} stays, the recorder saves to another folder", shown(&old)));
    }
    let step = rename_once(&old, &new);
    if let (Step::Done(_), Some(folder)) = (&step, &saved) {
        let inside = new.join(folder.strip_prefix(&old).unwrap_or(Path::new("")));
        if let Err(error) = crate::recorder::save_folder(&file, &inside.to_string_lossy()) { return Step::Retry(format!("the recorder folder was not updated: {error}")); }
    }
    step
}

// Ids the Deck stored in its own settings (MCP server targets, scopes, plugin states), wherever they appear as a key or a
// string value. A renamed key already there is never overwritten.
const DECK_IDS: [(&str, &str); 3] = [("plugin:frugal:accounts", "plugin:frugale:accounts"), PLUGIN_IDS[0], PLUGIN_IDS[1]];

fn rename_ids(value: &mut Value, changes: &mut Vec<String>) {
    match value {
        Value::Object(map) => {
            for (old, new) in DECK_IDS {
                if map.contains_key(new) { continue; }
                if let Some(moved) = map.remove(old) { map.insert(new.into(), moved); changes.push(format!("{old} -> {new}")); }
            }
            map.values_mut().for_each(|value| rename_ids(value, changes));
        }
        Value::Array(items) => items.iter_mut().for_each(|value| rename_ids(value, changes)),
        Value::String(text) => {
            if let Some((old, new)) = DECK_IDS.iter().find(|(old, _)| text == old) { changes.push(format!("{old} -> {new}")); *text = (*new).into(); }
        }
        _ => {}
    }
}

fn deck_ids(settings: &mut Value) -> Vec<String> {
    let mut changes = Vec::new();
    rename_ids(settings, &mut changes);
    changes.sort();
    changes.dedup();
    changes
}

// The plugin's own engine values were renamed with it; its settings tool only accepts the new ones.
// frugal: per-project settings files keep the old value, which the plugin still reads.
fn plugin_engines(settings: &mut Value) -> Vec<String> {
    let mut changes = Vec::new();
    for key in ["ui_engine", "logo_engine"] {
        if settings.get(key).and_then(Value::as_str) == Some("frugal") { settings[key] = "frugale".into(); changes.push(format!("{key} frugal -> frugale")); }
    }
    changes
}

pub fn run_with(places: &Places, mover: Mover) -> bool {
    let home = &places.home;
    let marker = under(home, NEW_DECK).join(MARKER);
    if marker.is_file() { return true; }
    let mut report = Report::default();
    // The folder first: the plugin's script and deck.db are still where the plugin expects them.
    report.add("~\\Frugal Deck", projects_folder(places, mover));
    let _ = fs::create_dir_all(home.join(".frugale"));
    for old in OLD_DECKS { report.add(&format!("~\\{old}"), rename_once(&home.join(old), &under(home, NEW_DECK))); }
    move_app_folders(places, &mut report);
    report.add("~\\.frugal", rename_once(&home.join(OLD_PLUGIN_DATA), &under(home, NEW_PLUGIN_DATA)));
    // Also when both folders exist: the new one is used, so its paths must not lead back to the old one.
    report.add("accounts.json", edit_json(&under(home, NEW_PLUGIN_DATA).join("accounts.json"), |accounts| {
        let mut changes = Vec::new();
        plugin_paths(accounts, &shown(home), &mut changes);
        changes
    }));
    migrate_store(home, &mut report);
    migrate_settings(home, &mut report);
    report.add("Deck settings.json", edit_json(&deck_dir(home).join("settings.json"), deck_ids));
    report.add("plugin settings.json", edit_json(&crate::compat::data_dir(home).join("settings.json"), plugin_engines));
    report.add("Videos", recordings(places));
    // The log goes where the data is; the marker (in the new folder only) when nothing is left to retry.
    let finished = !report.retry;
    let deck = if finished { under(home, NEW_DECK) } else { deck_dir(home) };
    if finished { let _ = fs::create_dir_all(&deck); }
    if !report.lines.is_empty() && deck.is_dir() {
        let ms = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map_or(0, |since| since.as_millis() as u64);
        let text: String = report.lines.iter().map(|line| format!("{} {line}\n", crate::elevated::iso(ms))).collect();
        let _ = fs::OpenOptions::new().create(true).append(true).open(deck.join(LOG)).and_then(|mut file| std::io::Write::write_all(&mut file, text.as_bytes()));
    }
    if finished { let _ = fs::write(deck.join(MARKER), b"{\"migrated\": true}\n"); }
    finished
}

pub fn run() {
    let Some(home) = std::env::var_os("USERPROFILE").map(PathBuf::from) else { return };
    if under(&home, NEW_DECK).join(MARKER).is_file() { return; }
    let videos = crate::recorder::known_folder(&windows::Win32::UI::Shell::FOLDERID_Videos).ok();
    let places = Places { home: home.clone(), roaming: std::env::var_os("APPDATA").map(PathBuf::from), local: std::env::var_os("LOCALAPPDATA").map(PathBuf::from), videos };
    run_with(&places, &|from, to| {
        let store = deck_dir(&home).join("store");
        let root = crate::accounts::frugal_dir(&store).or_else(|| crate::accounts::frugal_dir(&home.join(".claude"))).ok_or("the Frugale plugin is not installed")?;
        let script = root.join("hooks/projects.py");
        if !script.is_file() { return Err("the plugin has no hooks/projects.py".into()); }
        crate::projects_move::run_script(&script, &home, &crate::projects_move::move_args(from, to, false, &[], false))
    });
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;
    use std::sync::atomic::{AtomicU32, Ordering};

    struct Temp(PathBuf);
    impl Temp {
        fn new() -> Self {
            static COUNT: AtomicU32 = AtomicU32::new(0);
            let path = std::env::temp_dir().join(format!("deck-migrate-{}-{}", std::process::id(), COUNT.fetch_add(1, Ordering::Relaxed)));
            let _ = fs::remove_dir_all(&path);
            fs::create_dir_all(&path).unwrap();
            Self(path)
        }
        fn places(&self) -> Places {
            let roaming = self.0.join("Roaming");
            let local = self.0.join("Local");
            let videos = self.0.join("Videos");
            for dir in [&roaming, &local, &videos] { fs::create_dir_all(dir).unwrap(); }
            Places { home: self.0.join("home"), roaming: Some(roaming), local: Some(local), videos: Some(videos) }
        }
    }
    impl Drop for Temp {
        fn drop(&mut self) { let _ = fs::remove_dir_all(&self.0); }
    }

    fn write(path: &Path, text: &str) {
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        fs::write(path, text).unwrap();
    }
    fn read(path: &Path) -> Value { serde_json::from_str(&fs::read_to_string(path).unwrap()).unwrap() }
    fn moves(from: &Path, to: &Path) -> Result<Value, String> {
        fs::rename(from, to).map_err(|error| error.to_string())?;
        Ok(json!({"ok": true}))
    }
    fn never(_: &Path, _: &Path) -> Result<Value, String> { panic!("the plugin must not run") }

    // The old layout of one machine: every folder the migration knows about.
    fn old_layout(places: &Places) {
        let home = &places.home;
        let store = home.join(".frugal-deck/store");
        let cache = store.join("plugins/cache/frugal/frugal/1.2.0");
        write(&cache.join("hooks/projects.py"), "script");
        write(&store.join("plugins/marketplaces/frugal/marketplace.json"), "{}");
        write(&store.join("plugins/cache/caveman/caveman/3b74/readme.md"), "other");
        let caveman = store.join("plugins/cache/caveman/caveman/3b74");
        write(&store.join("plugins/installed_plugins.json"), &json!({"version": 2, "plugins": {
            "frugal@frugal": [{"scope": "user", "installPath": cache, "version": "1.2.0"}],
            "caveman@caveman": [{"scope": "user", "installPath": caveman, "version": "3b74"}],
        }}).to_string());
        write(&store.join("plugins/known_marketplaces.json"), &json!({
            "frugal": {"source": {"source": "github", "repo": "frugal-hq/frugal"}, "installLocation": store.join("plugins/marketplaces/frugal")},
            "other": {"installLocation": "D:\\elsewhere"},
        }).to_string());
        write(&store.join("settings.json"), &json!({"enabledPlugins": {"frugal@frugal": true}}).to_string());
        write(&home.join(".frugal-deck/settings.json"), &json!({"accounts": [{"id": "side", "name": "Side", "configDir": home.join(".claude-side")}]}).to_string());
        write(&home.join(".frugal-deck/ui.json"), "{}");
        write(&home.join(".claude/settings.json"), &json!({"model": "x", "enabledPlugins": {"frugal@frugal-hq": false, "other@market": true}, "extraKnownMarketplaces": {"frugal-hq": {"source": {"repo": "frugal-hq/frugal"}}, "mine": {"source": {"repo": "me/other"}}}}).to_string());
        write(&home.join(".claude-side/settings.json"), &json!({"enabledPlugins": {"frugal@frugal-hq": true}}).to_string());
        write(&home.join(".frugal/accounts.json"), "{}");
        write(&home.join(".claude/plugins/data/frugal-inline/count-a"), "3");
        write(&home.join(".claude-side/plugins/data/frugal-frugal-hq/count-b"), "4");
        write(&home.join(".claude-side/plugins/data/caveman-inline/x"), "other");
        write(&home.join("Frugal Deck/Sessions/a.txt"), "chat");
        write(&places.roaming.clone().unwrap().join("frugal-deck/voice/model.bin"), "voice");
        write(&places.roaming.clone().unwrap().join("hq.frugal.deck/window.json"), "{}");
        write(&places.local.clone().unwrap().join("hq.frugal.deck/EBWebView/Default/Local Storage/x"), "ls");
        let videos = places.videos.clone().unwrap();
        write(&videos.join("Frugal Deck/take.mp4"), "video");
        write(&videos.join("Frugal Deck/inner/b.mp4"), "video");
        write(&home.join(".frugal-deck/recorder.json"), &json!({"other": 1, "folder": videos.join("Frugal Deck")}).to_string());
    }

    fn check_new_layout(places: &Places) {
        let home = &places.home;
        let (roaming, local, videos) = (places.roaming.clone().unwrap(), places.local.clone().unwrap(), places.videos.clone().unwrap());
        for old in [home.join(".frugal-deck"), home.join(".frugale-deck"), home.join(".frugal"), home.join("Frugal Deck"), roaming.join("frugal-deck"), roaming.join("hq.frugal.deck"), local.join("hq.frugal.deck"), videos.join("Frugal Deck")] {
            assert!(!old.exists(), "{} should be gone", old.display());
        }
        assert!(home.join(".frugale/plugin/accounts.json").is_file());
        assert_eq!(fs::read_to_string(home.join(".claude/plugins/data/frugale-inline/count-a")).unwrap(), "3");
        assert_eq!(fs::read_to_string(home.join(".claude-side/plugins/data/frugale-frugale/count-b")).unwrap(), "4");
        assert!(!home.join(".claude/plugins/data/frugal-inline").exists() && !home.join(".claude-side/plugins/data/frugal-frugal-hq").exists());
        assert!(home.join(".claude-side/plugins/data/caveman-inline/x").is_file());
        assert_eq!(fs::read_to_string(home.join("Frugale Deck/Sessions/a.txt")).unwrap(), "chat");
        assert!(roaming.join("frugale-deck/voice/model.bin").is_file() && roaming.join("hq.frugale.deck/window.json").is_file());
        assert!(local.join("hq.frugale.deck/EBWebView/Default/Local Storage/x").is_file());
        assert!(videos.join("Frugale Deck/take.mp4").is_file());
        let deck = home.join(".frugale").join("deck");
        assert!(deck.join("ui.json").is_file() && deck.join(MARKER).is_file() && deck.join(LOG).is_file());
        // The recorder keeps its other settings and points at the new folder.
        let recorder = read(&deck.join("recorder.json"));
        assert_eq!((recorder["other"].clone(), PathBuf::from(recorder["folder"].as_str().unwrap())), (json!(1), videos.join("Frugale Deck")));
        let plugins = deck.join("store/plugins");
        assert!(plugins.join("cache/frugale/frugale/1.2.0/hooks/projects.py").is_file());
        assert!(!plugins.join("cache/frugal").exists(), "the emptied old cache folder goes");
        assert!(plugins.join("marketplaces/frugale/marketplace.json").is_file());
        assert!(plugins.join("cache/caveman/caveman/3b74/readme.md").is_file());
        let registry = read(&plugins.join("installed_plugins.json"));
        assert!(registry["plugins"].get("frugal@frugal").is_none());
        assert_eq!(PathBuf::from(registry["plugins"]["frugale@frugale"][0]["installPath"].as_str().unwrap()), plugins.join("cache/frugale/frugale/1.2.0"));
        assert_eq!(PathBuf::from(registry["plugins"]["caveman@caveman"][0]["installPath"].as_str().unwrap()), plugins.join("cache/caveman/caveman/3b74"));
        let known = read(&plugins.join("known_marketplaces.json"));
        assert!(known.get("frugal").is_none());
        assert_eq!(known["frugale"]["source"]["repo"], "Frugale/frugale");
        assert_eq!(PathBuf::from(known["frugale"]["installLocation"].as_str().unwrap()), plugins.join("marketplaces/frugale"));
        assert_eq!(known["other"]["installLocation"], "D:\\elsewhere");
        assert_eq!(read(&deck.join("store/settings.json")), json!({"enabledPlugins": {"frugale@frugale": true}}));
        assert_eq!(read(&home.join(".claude/settings.json")), json!({"model": "x", "enabledPlugins": {"frugale@frugale": false, "other@market": true}, "extraKnownMarketplaces": {"frugale": {"source": {"repo": "Frugale/frugale"}}, "mine": {"source": {"repo": "me/other"}}}}));
        assert_eq!(read(&home.join(".claude-side/settings.json")), json!({"enabledPlugins": {"frugale@frugale": true}}));
    }

    #[test]
    fn fresh_old_layout_moves_everything() {
        let temp = Temp::new();
        let places = temp.places();
        old_layout(&places);
        assert!(run_with(&places, &moves));
        check_new_layout(&places);
    }

    #[test]
    fn already_migrated_changes_nothing() {
        let temp = Temp::new();
        let places = temp.places();
        write(&places.home.join(".frugale/deck").join(MARKER), "{}");
        write(&places.home.join(".frugal-deck/settings.json"), "{}");
        write(&places.home.join(".frugal/accounts.json"), "{}");
        write(&places.home.join("Frugal Deck/a.txt"), "chat");
        assert!(run_with(&places, &never));
        assert!(places.home.join(".frugal-deck/settings.json").is_file() && places.home.join(".frugal/accounts.json").is_file() && places.home.join("Frugal Deck/a.txt").is_file());
        assert!(!places.home.join(".frugale/plugin").exists() && !places.home.join(".frugale/deck").join(LOG).exists());
    }

    #[test]
    fn running_twice_is_the_same_as_once() {
        let temp = Temp::new();
        let places = temp.places();
        old_layout(&places);
        assert!(run_with(&places, &moves));
        let log = fs::read_to_string(places.home.join(".frugale/deck").join(LOG)).unwrap();
        assert!(run_with(&places, &never));
        assert_eq!(fs::read_to_string(places.home.join(".frugale/deck").join(LOG)).unwrap(), log);
        check_new_layout(&places);
    }

    #[test]
    fn fresh_install_only_writes_the_marker() {
        let temp = Temp::new();
        let places = temp.places();
        fs::create_dir_all(&places.home).unwrap();
        assert!(run_with(&places, &never));
        let names: Vec<_> = fs::read_dir(&places.home).unwrap().map(|entry| entry.unwrap().file_name().into_string().unwrap()).collect();
        assert_eq!(names, [".frugale"]);
        assert!(places.home.join(".frugale/deck").join(MARKER).is_file());
    }

    #[test]
    fn both_names_existing_are_left_alone() {
        let temp = Temp::new();
        let places = temp.places();
        let home = &places.home;
        write(&home.join(".frugal-deck/settings.json"), "old");
        write(&home.join(".frugale/deck/settings.json"), "new");
        write(&home.join(".frugal/accounts.json"), "old");
        write(&home.join(".frugale/plugin/accounts.json"), "new");
        write(&home.join("Frugal Deck/a.txt"), "old");
        write(&home.join("Frugale Deck/a.txt"), "new");
        write(&places.videos.clone().unwrap().join("Frugal Deck/a.mp4"), "old");
        write(&places.videos.clone().unwrap().join("Frugale Deck/a.mp4"), "new");
        assert!(run_with(&places, &never));
        for (old, new) in [(".frugal-deck/settings.json", ".frugale/deck/settings.json"), (".frugal/accounts.json", ".frugale/plugin/accounts.json"), ("Frugal Deck/a.txt", "Frugale Deck/a.txt")] {
            assert_eq!(fs::read_to_string(home.join(old)).unwrap(), "old");
            assert_eq!(fs::read_to_string(home.join(new)).unwrap(), "new");
        }
        assert_eq!(fs::read_to_string(places.videos.clone().unwrap().join("Frugal Deck/a.mp4")).unwrap(), "old");
        let log = fs::read_to_string(home.join(".frugale/deck").join(LOG)).unwrap();
        assert!(log.contains("both exist") && log.contains(".frugal-deck"), "{log}");
        assert!(home.join(".frugale/deck").join(MARKER).is_file());
    }

    #[test]
    fn the_interim_deck_folder_moves_too() {
        let temp = Temp::new();
        let places = temp.places();
        let home = &places.home;
        write(&home.join(".frugale-deck/settings.json"), "{}");
        assert!(run_with(&places, &never));
        assert!(home.join(".frugale/deck/settings.json").is_file() && !home.join(".frugale-deck").exists());
        // With both old folders, ~/.frugal-deck wins and ~/.frugale-deck stays, logged.
        let temp = Temp::new();
        let places = temp.places();
        let home = &places.home;
        old_layout(&places);
        write(&home.join(".frugale-deck/build-folder.txt"), "F:\\deck");
        assert!(run_with(&places, &moves));
        assert!(home.join(".frugale/deck/ui.json").is_file() && home.join(".frugale-deck/build-folder.txt").is_file());
        assert!(fs::read_to_string(home.join(".frugale/deck").join(LOG)).unwrap().contains("both exist"));
    }

    #[test]
    fn a_partial_previous_run_is_completed() {
        let temp = Temp::new();
        let places = temp.places();
        old_layout(&places);
        // The previous run moved the data folder and then stopped: no marker, the rest still carries the old names.
        let home = &places.home;
        fs::create_dir(home.join(".frugale")).unwrap();
        fs::rename(home.join(".frugal-deck"), home.join(".frugale/deck")).unwrap();
        let store = home.join(".frugale/deck/store/plugins");
        let installed = fs::read_to_string(store.join("installed_plugins.json")).unwrap().replace(".frugal-deck", r".frugale\\deck");
        write(&store.join("installed_plugins.json"), &installed);
        assert!(!home.join(".frugale/deck").join(MARKER).exists());
        assert!(run_with(&places, &moves));
        check_new_layout(&places);
    }

    #[test]
    fn a_refused_folder_move_is_retried_at_the_next_start() {
        let temp = Temp::new();
        let places = temp.places();
        old_layout(&places);
        let busy = |_: &Path, _: &Path| -> Result<Value, String> { Ok(json!({"ok": false, "error": "a terminal is open in it", "blockers": []})) };
        assert!(!run_with(&places, &busy));
        let home = &places.home;
        assert!(home.join("Frugal Deck/Sessions/a.txt").is_file() && !home.join(".frugale/deck").join(MARKER).exists());
        // Everything else moved already, and the log says why the folder did not.
        assert!(home.join(".frugale/deck/store/plugins/cache/frugale/frugale/1.2.0").is_dir());
        assert!(fs::read_to_string(home.join(".frugale/deck").join(LOG)).unwrap().contains("a terminal is open in it"));
        assert!(run_with(&places, &moves));
        check_new_layout(&places);
    }

    #[test]
    fn a_plugin_that_cannot_run_leaves_the_folder_and_finishes() {
        let temp = Temp::new();
        let places = temp.places();
        write(&places.home.join("Frugal Deck/a.txt"), "chat");
        assert!(run_with(&places, &|_: &Path, _: &Path| Err("no python".into())));
        assert!(places.home.join("Frugal Deck/a.txt").is_file() && !places.home.join("Frugale Deck").exists());
        assert!(fs::read_to_string(places.home.join(".frugale/deck").join(LOG)).unwrap().contains("no python"));
    }

    #[test]
    fn account_folders_follow_the_plugin_data_even_when_both_folders_exist() {
        let temp = Temp::new();
        let places = temp.places();
        let home = &places.home;
        let (old, new) = (home.join(".frugal"), home.join(".frugale").join("plugin"));
        fs::create_dir_all(&old).unwrap();
        let file = new.join("accounts.json");
        write(&file, &json!({"accounts": [{"id": "agy", "home": old.join("antigravity-agy")}, {"id": "test", "data_dir": old.join("opencode-test"), "used": 1}, {"config_dir": home.join(".claude")}]}).to_string());
        assert!(run_with(&places, &never));
        assert_eq!(read(&file), json!({"accounts": [{"id": "agy", "home": new.join("antigravity-agy")}, {"id": "test", "data_dir": new.join("opencode-test"), "used": 1}, {"config_dir": home.join(".claude")}]}));
        assert!(old.is_dir());
        let log = fs::read_to_string(home.join(".frugale/deck").join(LOG)).unwrap();
        assert!(log.contains("both exist") && log.contains("accounts.json: done"), "{log}");
        let mut again = read(&file);
        let mut changes = Vec::new();
        plugin_paths(&mut again, &shown(home), &mut changes);
        assert!(changes.is_empty());
    }

    #[test]
    fn only_paths_inside_the_old_plugin_folder_are_moved() {
        let home = r"C:\Users\a";
        assert_eq!(plugin_path(r"c:\users\A\.frugal\x", home).unwrap(), r"c:\users\A\.frugale\plugin\x");
        assert_eq!(plugin_path("C:/Users/a/.frugal/x/y", home).unwrap(), "C:/Users/a/.frugale/plugin/x/y");
        assert_eq!(plugin_path(r"C:\Users\a\.frugal", home).unwrap(), r"C:\Users\a\.frugale\plugin");
        for other in [r"C:\Users\a\.frugal-deck\x", r"C:\Users\a\.frugale\plugin\x", r"D:\Users\a\.frugal\x", r"C:\Users\ab\.frugal", "opencode/model"] {
            assert_eq!(plugin_path(other, home), None, "{other}");
        }
    }

    #[test]
    fn a_move_that_failed_logs_the_reason_in_its_items() {
        let failed = json!({"ok": false, "blockers": [], "items": [{"app": "Project", "status": "failed", "error": "file in use"}, {"app": "Git", "status": "restored"}]});
        assert_eq!(refusal(&failed), "Project: file in use");
        assert_eq!(refusal(&json!({"ok": false, "blockers": []})), r#"{"ok":false,"blockers":[]}"#);
    }

    #[test]
    fn deck_ids_and_engine_values_are_renamed() {
        let mut deck = json!({"mcpAuto": ["air", "plugin:frugal:accounts"], "mcpTargets": {"plugin:frugal:accounts": [{"serverCommand": ["python", "server.py"]}]},
            "pluginStates": {"frugal@frugal": "auto", "b@m": "off"}, "mcpAccountsOff": {"plugin:frugale:accounts": ["sm"], "plugin:frugal:accounts": ["x"]}, "note": "plugin:frugal:accounts is mine"});
        assert_eq!(deck_ids(&mut deck), ["frugal@frugal -> frugale@frugale", "plugin:frugal:accounts -> plugin:frugale:accounts"]);
        assert_eq!(deck, json!({"mcpAuto": ["air", "plugin:frugale:accounts"], "mcpTargets": {"plugin:frugale:accounts": [{"serverCommand": ["python", "server.py"]}]},
            "pluginStates": {"frugale@frugale": "auto", "b@m": "off"}, "mcpAccountsOff": {"plugin:frugale:accounts": ["sm"], "plugin:frugal:accounts": ["x"]}, "note": "plugin:frugal:accounts is mine"}));
        assert!(deck_ids(&mut deck).is_empty());
        let mut plugin = json!({"ui_engine": "frugal", "logo_engine": "lsf", "humanizer": "always"});
        assert_eq!(plugin_engines(&mut plugin), ["ui_engine frugal -> frugale"]);
        assert_eq!(plugin, json!({"ui_engine": "frugale", "logo_engine": "lsf", "humanizer": "always"}));
    }

    #[test]
    fn settings_keys_are_renamed_and_the_rest_kept() {
        let mut settings = json!({
            "theme": "dark",
            "enabledPlugins": {"frugal@frugal-hq": true, "caveman@caveman": false},
            "extraKnownMarketplaces": {"frugal-hq": {"source": {"repo": "frugal-hq/frugal"}}, "mine": {"source": 1}},
            "hooks": {"x": []},
        });
        let changes = rename_in_settings(&mut settings);
        assert_eq!(changes, ["frugal@frugal-hq -> frugale@frugale", "frugal-hq -> frugale", "source frugal-hq/frugal -> Frugale/frugale"]);
        assert_eq!(settings, json!({
            "theme": "dark",
            "enabledPlugins": {"caveman@caveman": false, "frugale@frugale": true},
            "extraKnownMarketplaces": {"mine": {"source": 1}, "frugale": {"source": {"repo": "Frugale/frugale"}}},
            "hooks": {"x": []},
        }));
        // Both old ids: frugal@frugal wins, the other stays. A renamed id already there is never overwritten.
        let mut both = json!({"enabledPlugins": {"frugal@frugal": true, "frugal@frugal-hq": false}});
        assert_eq!(rename_in_settings(&mut both), ["frugal@frugal -> frugale@frugale"]);
        assert_eq!(both, json!({"enabledPlugins": {"frugale@frugale": true, "frugal@frugal-hq": false}}));
        let mut renamed = json!({"enabledPlugins": {"frugal@frugal": false, "frugale@frugale": true}});
        assert!(rename_in_settings(&mut renamed).is_empty());
        assert_eq!(renamed, json!({"enabledPlugins": {"frugal@frugal": false, "frugale@frugale": true}}));
        let mut untouched = json!({"enabledPlugins": {"other@market": true}});
        assert!(rename_in_settings(&mut untouched).is_empty());
        assert_eq!(untouched, json!({"enabledPlugins": {"other@market": true}}));
        let mut bare = json!({"theme": "dark"});
        assert!(rename_in_settings(&mut bare).is_empty());
        assert_eq!(bare, json!({"theme": "dark"}), "no empty keys are added");
    }

    #[test]
    fn only_the_old_repository_is_pointed_at_the_new_one() {
        let source = |source: Value| { let mut entry = json!({"source": source}); (new_source(&mut entry), entry["source"].clone()) };
        assert_eq!(source(json!({"source": "github", "repo": "frugal-hq/frugal"})), (true, json!({"source": "github", "repo": "Frugale/frugale"})));
        assert_eq!(source(json!({"repo": "Frugal-HQ/Frugal"})), (true, json!({"repo": "Frugale/frugale"})));
        assert_eq!(source(json!({"source": "git", "url": "https://github.com/frugal-hq/frugal.git"})), (true, json!({"source": "git", "url": "https://github.com/Frugale/frugale.git"})));
        for other in [json!({"repo": "frugal-hq/frugal-extras"}), json!({"repo": "me/frugal-hq/frugal"}), json!({"url": "https://example.com/frugal-hq/frugal"}), json!({"path": "C:\\frugal-hq\\frugal"}), json!(1)] {
            assert_eq!(source(other.clone()), (false, other));
        }
        assert!(!new_source(&mut json!({})));
    }

    #[test]
    fn a_settings_file_that_cannot_be_read_is_left_as_it_is() {
        let temp = Temp::new();
        let file = temp.0.join("settings.json");
        write(&file, "{ not json");
        assert!(matches!(edit_json(&file, rename_in_settings), Step::Skipped(text) if text.contains("cannot be read")));
        assert_eq!(fs::read_to_string(&file).unwrap(), "{ not json");
    }

    #[test]
    fn stored_paths_follow_the_renamed_folders() {
        assert_eq!(renamed_path(r"C:\Users\a\.frugal-deck\store\plugins\cache\frugal\frugal\1.2.0"), r"C:\Users\a\.frugale\deck\store\plugins\cache\frugale\frugale\1.2.0");
        assert_eq!(renamed_path("C:/Users/a/.frugal-deck/store/plugins/cache/frugal-hq/frugal/1.0"), "C:/Users/a/.frugale/deck/store/plugins/cache/frugale/frugale/1.0");
        assert_eq!(renamed_path(r"C:\Users\a\.frugal-deck\store\plugins\marketplaces\frugal"), r"C:\Users\a\.frugale\deck\store\plugins\marketplaces\frugale");
        assert_eq!(renamed_path(r"C:\Users\a\.frugal-deck\store\plugins\cache\caveman\caveman\3b"), r"C:\Users\a\.frugale\deck\store\plugins\cache\caveman\caveman\3b");
        assert_eq!(renamed_path(r"C:\Users\a\.frugale-deck\store\plugins\cache\frugale\frugale\1.2.0"), r"C:\Users\a\.frugale\deck\store\plugins\cache\frugale\frugale\1.2.0");
        assert_eq!(renamed_path(r"C:\work\frugal\cache\frugal"), r"C:\work\frugal\cache\frugal");
        assert_eq!(renamed_path("relative"), "relative");
    }

    #[test]
    fn the_store_folders_are_renamed_and_listed_again() {
        let temp = Temp::new();
        let places = temp.places();
        old_layout(&places);
        let mut report = Report::default();
        fs::create_dir(places.home.join(".frugale")).unwrap();
        fs::rename(places.home.join(".frugal-deck"), places.home.join(".frugale/deck")).unwrap();
        migrate_store(&places.home, &mut report);
        assert!(!report.retry);
        let plugins = places.home.join(".frugale/deck/store/plugins");
        assert!(plugins.join("cache/frugale/frugale/1.2.0").is_dir() && !plugins.join("cache/frugal").exists());
        assert!(plugins.join("marketplaces/frugale").is_dir() && !plugins.join("marketplaces/frugal").exists());
        assert!(read(&plugins.join("installed_plugins.json"))["plugins"]["frugale@frugale"].is_array());
        assert!(read(&plugins.join("known_marketplaces.json"))["frugale"].is_object());
    }
}
