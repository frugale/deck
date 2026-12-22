use super::backup::db_signature;
use super::config::{json_input, repr, SavedPaths};
use super::filesystem::{linked, signature, Signature};
use super::job::{lock, Job, Planned, Stage};
use super::logs::{self, Mention};
use super::sessions::{descendants, sorted_children, PathRewrite, SessionPlan};
use super::sql::{Kind, SqlEdit};
use super::{config, git, lexists, missing, plain, restart, xml, Locations};
use crate::compat::under;
use anyhow::{ensure, Result};
use serde_json::{json, Value};
use std::collections::{BTreeMap, BTreeSet};
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, AtomicUsize, Ordering};
use std::sync::Arc;

pub(crate) enum Content {
    Text {
        expected: Option<Signature>,
        bytes: Vec<u8>,
        safe: Option<String>,
    },
    Sql(SqlEdit),
}

pub(crate) struct Edit {
    pub path: PathBuf,
    pub owner: String,
    pub content: Content,
    pub count: usize,
    pub generic: bool,
}

pub(crate) struct AppPlan {
    pub source: PathBuf,
    pub target: PathBuf,
    pub(super) saved: SavedPaths,
    pub(super) rewrite: PathRewrite,
    pub(super) job: Arc<Job>,
    // A check: rewritten logs are not kept and earlier reads are reused.
    pub(super) lean: bool,
    pub edits: Vec<Edit>,
    pub group_folders: BTreeMap<String, PathBuf>,
    pub owners: BTreeSet<String>,
    pub skipped: Vec<String>,
    pub manual: Vec<Value>,
    pub updates: Vec<Value>,
    pub(super) locked: usize,
}

pub(crate) fn move_item(
    items: &mut Vec<Value>,
    app: &str,
    item: impl ToString,
    status: &str,
    extra: Value,
) {
    let mut entry = json!({"app": app, "item": item.to_string(), "status": status});
    if let Value::Object(extra) = extra {
        entry.as_object_mut().unwrap().extend(extra);
    }
    items.push(entry);
}

pub(crate) fn category(app: &str) -> &'static str {
    match app {
        "Claude transcripts" => "claude_transcripts",
        "Claude config" => "claude_config",
        "Frugale Deck" | "Deck settings" => "deck",
        "JetBrains" => "jetbrains",
        "Antigravity" | "Code" | "Cursor" => "vscode",
        "Codex" => "codex",
        "Git" => "git",
        _ => "other",
    }
}

pub(super) fn children(path: &Path) -> Result<Vec<PathBuf>> {
    match sorted_children(path) {
        Err(error) if error.downcast_ref::<std::io::Error>().is_some_and(missing) => Ok(Vec::new()),
        other => other,
    }
}

impl AppPlan {
    pub(crate) fn plan(
        source: &Path,
        target: &Path,
        locations: &Locations,
        processes: &BTreeMap<u32, String>,
    ) -> Result<Self> {
        let mut plan = Self::new(source, target, &locations.home);
        plan.inspect(locations, processes)?;
        Ok(plan)
    }

    pub(crate) fn new(source: &Path, target: &Path, home: &Path) -> Self {
        Self {
            source: source.to_owned(),
            target: target.to_owned(),
            saved: SavedPaths::new(source, target, false),
            rewrite: PathRewrite::new(source, target, home),
            job: Arc::new(Job::new()),
            lean: false,
            edits: Vec::new(),
            group_folders: BTreeMap::new(),
            owners: BTreeSet::new(),
            skipped: Vec::new(),
            manual: Vec::new(),
            updates: Vec::new(),
            locked: 0,
        }
    }

    pub(crate) fn inspect(
        &mut self,
        locations: &Locations,
        processes: &BTreeMap<u32, String>,
    ) -> Result<()> {
        let home = &locations.home;
        let [roaming, local] = locations.app_config_roots()?;
        let mut claude = vec![
            home.join(".claude.json"),
            under(home, ".claude/.claude.json"),
        ];
        claude.extend(
            children(home)?
                .into_iter()
                .filter(|path| filename(path).to_lowercase().starts_with(".claude-"))
                .map(|path| path.join(".claude.json")),
        );
        for path in claude {
            if plain(&path, home, false)? {
                self.json(&path, "Claude config", &["projects"])?;
            }
        }
        let deck = locations.deck();
        let databases = databases(locations, &roaming)?;
        self.sqlite_of(&databases, "Frugale Deck")?;
        let settings = deck.join("settings.json");
        if plain(&settings, home, false)? {
            self.json(
                &settings,
                "Deck settings",
                &["mcpOn", "mcpOff", "autoPicks"],
            )?;
        }
        let mut xml_files = Vec::new();
        let jetbrains = roaming.join("JetBrains");
        if plain(&jetbrains, &roaming, true)? {
            for product in children(&jetbrains)? {
                for name in [
                    "recentProjects.xml",
                    "trusted-paths.xml",
                    "recentSolutions.xml",
                ] {
                    xml_files.push((product.join("options").join(name), roaming.as_path()));
                }
            }
        }
        let idea = self.source.join(".idea");
        let source = self.source.clone();
        if plain(&idea, &source, true)? {
            xml_files.extend(
                children(&idea)?
                    .into_iter()
                    .filter(|path| suffix(path) == "xml")
                    .map(|path| (path, source.as_path())),
            );
        }
        xml_files.sort();
        for (path, base) in xml_files {
            if plain(&path, base, false)? {
                self.text(&path, "JetBrains", |raw, rewrite| {
                    xml::rewrite_jetbrains(raw, |s| rewrite.rewrite(s))
                })?;
            }
        }
        for app in ["Antigravity", "Code", "Cursor"] {
            let user = roaming.join(app).join("User");
            let storage = user.join("globalStorage");
            let mut files = vec![storage.join("storage.json")];
            let workspaces = user.join("workspaceStorage");
            if plain(&workspaces, &roaming, true)? {
                files.extend(
                    children(&workspaces)?
                        .into_iter()
                        .map(|path| path.join("workspace.json")),
                );
            }
            for path in files {
                if plain(&path, &roaming, false)? {
                    self.json(&path, app, &[])?;
                }
            }
            self.sqlite_of(&databases, app)?;
        }
        let codex = home.join(".codex");
        let global = codex.join(".codex-global-state.json");
        if plain(&global, home, false)? {
            self.json(&global, "Codex", &[])?;
        }
        self.sqlite_of(&databases, "Codex")?;
        let sessions = codex.join("sessions");
        if plain(&sessions, home, true)? {
            for (path, log) in self.codex_logs(&sessions)? {
                let count = log.facts.map_or(0, |facts| facts.count(&self.rewrite));
                self.save_edit(
                    path,
                    "Codex",
                    Content::Text {
                        expected: Some(log.signature),
                        bytes: log.content,
                        safe: None,
                    },
                    count,
                    false,
                );
            }
        }
        let gitconfig = home.join(".gitconfig");
        let add_safe = git::is_repo(&self.source);
        let existing = plain(&gitconfig, home, false)?;
        if existing || add_safe && !lexists(&gitconfig) {
            let (expected, raw) = if existing {
                (Some(signature(&gitconfig)?), fs::read(&gitconfig)?)
            } else {
                (None, Vec::new())
            };
            let (bytes, count, safe) = git::move_config(
                &gitconfig,
                &raw,
                |s| self.rewrite.rewrite(s),
                &self.target,
                add_safe,
            )?;
            self.save_edit(
                gitconfig,
                "Git",
                Content::Text {
                    expected,
                    bytes,
                    safe,
                },
                count,
                false,
            );
        }
        self.sqlite_of(&databases, "ModrinthApp")?;
        let studio = under(&local, "Microsoft/VisualStudio");
        if plain(&studio, &local, true)? {
            for version in children(&studio)? {
                let path = version.join("ApplicationPrivateSettings.xml");
                if filename(&version).starts_with("16.0_") && plain(&path, &local, false)? {
                    self.text(&path, "VS 2019", |raw, rewrite| {
                        xml::rewrite_vs(raw, |s| rewrite.rewrite(s))
                    })?;
                }
            }
        }
        self.inspect_manual(&roaming, &local)?;
        self.generic(&roaming, &local, home, processes)?;
        Ok(())
    }

    fn codex_logs(&self, sessions: &Path) -> Result<Vec<(PathBuf, logs::Log)>> {
        let mut files = Vec::new();
        for (path, info) in descendants(sessions)? {
            if suffix(&path) == "jsonl" && info.is_file() && !linked(&info) {
                files.push((path, info));
            }
        }
        let bytes: u64 = files.iter().map(|(_, info)| info.len()).sum();
        let mention = Mention::new(&self.source);
        let (read, done) = (AtomicU64::new(0), AtomicUsize::new(0));
        let threads = (self.job.threads() / 2).max(2);
        let found = self.job.map(threads, &files, |(path, info)| {
            let log = logs::scan(
                &self.job,
                path,
                Some(info),
                false,
                &self.rewrite,
                Some(&mention),
                !self.lean,
            );
            let read = read.fetch_add(info.len(), Ordering::Relaxed) + info.len();
            let done = done.fetch_add(1, Ordering::Relaxed) + 1;
            let fraction = read as f64 / bytes.max(1) as f64;
            self.job
                .step(Stage::Apps, fraction / 2.0, done, files.len());
            log
        })?;
        files
            .into_iter()
            .zip(found)
            .map(|((path, _), log)| Ok((path, log?)))
            .collect()
    }

    /// Reads the slow app data into the job while the other stages run; `inspect` then reports from
    /// it, and repeats whatever failed here.
    pub(super) fn prefetch(&self, locations: &Locations, processes: &BTreeMap<u32, String>) {
        let home = &locations.home;
        let sessions = home.join(".codex").join("sessions");
        if plain(&sessions, home, true).is_ok_and(|found| found) {
            let _ = self.job.timed("codex", || self.codex_logs(&sessions));
        }
        if let Ok([roaming, local]) = locations.app_config_roots() {
            if let Ok(databases) = databases(locations, &roaming) {
                let _ = self.job.map(4, &databases, |(path, _, kind)| {
                    let _ = self.planned(path, *kind);
                });
            }
            let _ = self.generic_scan(&roaming, &local, home, processes);
        }
    }

    pub(crate) fn update(
        &mut self,
        owner: &str,
        how: &str,
        path: &Path,
        needs_click: bool,
        note: &str,
    ) {
        let index = self.updates.iter().position(|entry| entry["app"] == owner && entry["how"] == how)
            .unwrap_or_else(|| {
                self.updates.push(json!({"app": owner, "how": how, "files": [], "needs_click": needs_click, "note": note}));
                self.updates.len() - 1
            });
        let files = self.updates[index]["files"].as_array_mut().unwrap();
        let path = json!(path);
        if !files.contains(&path) {
            files.push(path);
        }
    }

    pub(crate) fn manual_update(&mut self, owner: &str, path: &Path, note: &str, steps: &str) {
        self.update(owner, "manual", path, true, note);
        self.manual_entry(owner, note, steps);
    }

    pub(super) fn manual_entry(&mut self, owner: &str, note: &str, steps: &str) {
        if !self.manual.iter().any(|item| item["app"] == owner) {
            self.manual
                .push(json!({"app": owner, "why": note, "steps": steps}));
        }
    }

    pub(super) fn save_edit(
        &mut self,
        path: PathBuf,
        owner: &str,
        content: Content,
        count: usize,
        generic: bool,
    ) {
        if count == 0 {
            return;
        }
        let sql = matches!(content, Content::Sql(_));
        if sql || restart::known_owner(owner) {
            self.owners.insert(owner.to_owned());
        }
        self.update(
            owner,
            if sql { "sqlite" } else { "rewrite" },
            &path,
            false,
            "",
        );
        self.edits.push(Edit {
            path,
            owner: owner.to_owned(),
            content,
            count,
            generic,
        });
    }

    fn text(
        &mut self,
        path: &Path,
        owner: &str,
        transform: impl FnOnce(&[u8], &PathRewrite) -> Result<(Vec<u8>, usize)>,
    ) -> Result<()> {
        let expected = Some(signature(path)?);
        let (bytes, count) = transform(&fs::read(path)?, &self.rewrite)?;
        self.save_edit(
            path.to_owned(),
            owner,
            Content::Text {
                expected,
                bytes,
                safe: None,
            },
            count,
            false,
        );
        Ok(())
    }

    fn json(&mut self, path: &Path, owner: &str, maps: &[&str]) -> Result<()> {
        let mut skipped = Vec::new();
        self.text(path, owner, |raw, rewrite| {
            let mut data = json_input(raw)?;
            let count = if maps.is_empty() {
                config::translate_json(&mut data, &|value| rewrite.rewrite(value))?
            } else {
                ensure!(
                    data.is_object(),
                    "expected a JSON object: {}",
                    path.display()
                );
                let mut count = 0;
                for &field in maps {
                    let Some(entries) = data.get_mut(field).and_then(Value::as_object_mut) else {
                        continue;
                    };
                    let keys: Vec<_> = entries.keys().cloned().collect();
                    for key in keys {
                        let (folder, group) = if field == "autoPicks" {
                            key.split_once('|')
                                .map_or((key.as_str(), None), |(folder, group)| {
                                    (folder, Some(group))
                                })
                        } else {
                            (key.as_str(), None)
                        };
                        let changed = if field == "autoPicks" && !cfg!(windows) {
                            // autoPicks keys are case-insensitive even on Unix.
                            let mut insensitive = rewrite.clone();
                            insensitive.ignore_case = true;
                            insensitive.rewrite(folder)
                        } else {
                            rewrite.rewrite(folder)
                        };
                        if changed == folder {
                            continue;
                        }
                        let changed = if owner == "Deck settings"
                            && (field == "autoPicks" || cfg!(windows))
                        {
                            changed.to_lowercase()
                        } else {
                            changed
                        };
                        let new_key = group
                            .map_or_else(|| changed.clone(), |group| format!("{changed}|{group}"));
                        if new_key == key {
                            continue;
                        }
                        if entries.contains_key(&new_key) && entries[&key] != entries[&new_key] {
                            skipped.push(format!(
                                "{}: kept conflicting {field} key {}; destination key exists",
                                path.display(),
                                repr(&key)
                            ));
                            continue;
                        }
                        let value = entries.shift_remove(&key).unwrap();
                        entries.insert(new_key, value);
                        count += 1;
                    }
                }
                count
            };
            Ok((
                if count == 0 {
                    raw.to_vec()
                } else {
                    serde_json::to_vec_pretty(&data)?
                },
                count,
            ))
        })?;
        self.skipped.extend(skipped);
        Ok(())
    }

    fn sqlite_of(&mut self, databases: &[Database], owner: &str) -> Result<()> {
        for (path, _, kind) in databases.iter().filter(|(_, app, _)| *app == owner) {
            let found = self.planned(path, *kind)?;
            self.database(path, owner, *kind, false, found);
        }
        Ok(())
    }

    /// What the move changes in one database. A check reuses an earlier answer for the same target
    /// while the database is the same.
    fn planned(&self, path: &Path, kind: Kind) -> Result<(SqlEdit, usize, Vec<String>)> {
        if self.lean {
            let cached = lock(&self.job.cache).databases.get(path).cloned();
            if let Some(cached) = cached {
                if cached.target == self.target
                    && cached.groups == self.group_folders
                    && cached.found.0.expected == db_signature(path)?
                {
                    return Ok(cached.found.clone());
                }
            }
        }
        let found = SqlEdit::plan(
            path,
            kind,
            &self.rewrite,
            &self.saved,
            &self.group_folders,
            None,
            false,
        )?;
        if self.lean {
            let planned = Planned {
                target: self.target.clone(),
                groups: self.group_folders.clone(),
                found: found.clone(),
            };
            lock(&self.job.cache)
                .databases
                .insert(path.to_owned(), Arc::new(planned));
        }
        Ok(found)
    }

    pub(super) fn database(
        &mut self,
        path: &Path,
        owner: &str,
        kind: Kind,
        running: bool,
        (edit, count, manual): (SqlEdit, usize, Vec<String>),
    ) {
        if !manual.is_empty() {
            self.manual_update(
                owner,
                path,
                &format!("paths in {}", manual.join(", ")),
                "Update the project path in ModrinthApp.",
            );
        }
        if count > 0 && running {
            self.owners.insert(owner.to_owned());
            self.update(
                owner,
                "sqlite",
                path,
                false,
                "Close the app before moving the project.",
            );
        } else {
            self.save_edit(
                path.to_owned(),
                owner,
                Content::Sql(edit),
                count,
                kind == Kind::Generic,
            );
        }
    }

    pub(crate) fn report_skips(&mut self) -> &[String] {
        if self.locked != 0
            && !self
                .skipped
                .iter()
                .any(|s| s.starts_with("Skipped ") && s.contains("locked or permission"))
        {
            self.skipped.push(format!(
                "Skipped {} locked or permission-denied files while checking saved paths.",
                self.locked
            ));
        }
        &self.skipped
    }

    pub(crate) fn finish_updates(&self, items: &mut Vec<Value>) {
        for entry in &self.updates {
            let app = entry["app"].as_str().unwrap();
            match entry["how"].as_str() {
                Some("manual") => move_item(
                    items,
                    app,
                    entry["files"][0].as_str().unwrap(),
                    "skipped",
                    json!({"error": entry["note"], "needs_click": true}),
                ),
                Some("re-add") => {
                    let (status, extra) = restart::readd_github(&self.target);
                    move_item(items, app, self.target.display(), status, extra);
                }
                _ => {}
            }
        }
    }

    pub(crate) fn include_sessions(&mut self, sessions: &SessionPlan) {
        for path in &sessions.transcript_updates {
            self.update("Claude transcripts", "rewrite", path, false, "");
        }
        self.skipped.extend(sessions.skipped.iter().cloned());
    }
}

pub(super) fn filename(path: &Path) -> &str {
    path.file_name()
        .and_then(|value| value.to_str())
        .unwrap_or_default()
}

type Database = (PathBuf, &'static str, Kind);

// The app databases with known tables, with their app.
fn databases(locations: &Locations, roaming: &Path) -> Result<Vec<Database>> {
    let home = &locations.home;
    let mut found = Vec::new();
    let mut add = |path: PathBuf, base: &Path, app, kind| -> Result<()> {
        if plain(&path, base, false)? {
            found.push((path, app, kind));
        }
        Ok(())
    };
    add(
        locations.deck().join("deck.db"),
        home,
        "Frugale Deck",
        Kind::Deck,
    )?;
    for app in ["Antigravity", "Code", "Cursor"] {
        let db = under(&roaming.join(app), "User/globalStorage/state.vscdb");
        add(db, roaming, app, Kind::Vscode)?;
    }
    let codex = home.join(".codex");
    if plain(&codex, home, true)? {
        for path in children(&codex)? {
            if filename(&path).to_lowercase().starts_with("state_") && suffix(&path) == "sqlite" {
                add(path, home, "Codex", Kind::Codex)?;
            }
        }
    }
    let modrinth = under(roaming, "ModrinthApp/app.db");
    add(modrinth, roaming, "ModrinthApp", Kind::Modrinth)?;
    Ok(found)
}

pub(super) fn suffix(path: &Path) -> String {
    path.extension()
        .and_then(|value| value.to_str())
        .unwrap_or_default()
        .to_ascii_lowercase()
}
