use super::apps::{move_item, AppPlan, Content};
use super::git::Worktrees;
use super::filesystem::{
    atomic_write, check_windows_locks, cleanup_source, copy_file, link_targets, linked,
    move_folder, recreated_links, rename, retarget_link, set_stat, signature, tree, RecreatedLink,
    Scratch, Signature,
};
use super::registry::{
    backup_root, indexed_rows, lock_state, log_move, restore_index, timestamp, State,
};
use super::sessions::{claude_entry, claude_session, deck_tail, session_id, SessionPlan};
use super::{
    has_parent, lexists, missing, path_key, plain, relative, relocated, resolve, Locations,
};
use anyhow::{anyhow, bail, ensure, Result};
use rusqlite::{backup::Backup as SqlBackup, Connection, OpenFlags};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use sha2::{Digest, Sha256};
use std::collections::{BTreeMap, BTreeSet};
use std::fs;
use std::io::{self, Read};
use std::path::{Path, PathBuf};
use std::time::{Duration, SystemTime};

type LinkChange = (PathBuf, PathBuf, PathBuf, PathBuf, bool);

#[derive(Serialize, Deserialize)]
#[serde(untagged)]
pub(crate) enum FolderState {
    Done(bool),
    Pending(String),
}

impl FolderState {
    fn finished(&self) -> bool {
        matches!(self, Self::Done(true))
    }
    fn started(&self) -> bool {
        !matches!(self, Self::Done(false))
    }
}

#[derive(Serialize, Deserialize)]
struct SavedFile {
    backup: Option<String>,
    sqlite: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    inode: Option<[u128; 2]>,
    #[serde(default, skip_serializing_if = "is_false")]
    generic: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    safe: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    written: Option<String>,
}

fn is_false(value: &bool) -> bool {
    !value
}

#[derive(Serialize, Deserialize)]
struct JournalEntry {
    app: String,
    item: PathBuf,
}

#[derive(Serialize, Deserialize)]
struct Manifest {
    from: PathBuf,
    to: PathBuf,
    files: BTreeMap<PathBuf, SavedFile>,
    owners: Vec<String>,
    index: Vec<(usize, Value)>,
    folder: FolderState,
    applied: Vec<PathBuf>,
    renames: Vec<Vec<String>>,
    links: Vec<LinkChange>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    worktrees: Option<Vec<PathBuf>>,
    #[serde(default)]
    journal: Vec<JournalEntry>,
    #[serde(default, skip_serializing_if = "is_false")]
    undone: bool,
    #[serde(flatten)]
    extra: BTreeMap<String, Value>,
}

pub(crate) struct Backup {
    pub path: PathBuf,
    manifest: Manifest,
}

fn valid_timestamp(timestamp: &str) -> bool {
    let bytes = timestamp.as_bytes();
    bytes.len() == 22
        && bytes[8] == b'T'
        && bytes[21] == b'Z'
        && bytes[..8]
            .iter()
            .chain(&bytes[9..21])
            .all(u8::is_ascii_digit)
}

impl Backup {
    pub(crate) fn create(
        locations: &Locations,
        source: &Path,
        target: &Path,
        data: &State,
    ) -> Result<Self> {
        let root = backup_root(locations)?;
        fs::create_dir_all(&root)?;
        let path = root.join(timestamp()?);
        fs::create_dir(&path)?;
        let mut backup = Self {
            path,
            manifest: Manifest {
                from: source.to_owned(),
                to: target.to_owned(),
                files: BTreeMap::new(),
                owners: Vec::new(),
                index: indexed_rows(data, source, target),
                folder: FolderState::Done(false),
                applied: Vec::new(),
                renames: Vec::new(),
                links: Vec::new(),
                worktrees: Some(vec![source.to_owned()]),
                journal: Vec::new(),
                undone: false,
                extra: BTreeMap::new(),
            },
        };
        backup.write_manifest()?;
        let index = locations.index();
        if index.is_file() {
            let expected = signature(&index)?;
            backup_file(&index, &backup.path.join("projects.json"), false)?;
            ensure!(
                signature(&index)? == expected,
                "file changed while backing up: {}",
                index.display()
            );
            backup.manifest.files.insert(
                index,
                SavedFile {
                    backup: Some("projects.json".into()),
                    sqlite: false,
                    inode: None,
                    generic: false,
                    safe: None,
                    written: None,
                },
            );
            backup.write_manifest()?;
        }
        Ok(backup)
    }

    fn write_manifest(&self) -> Result<()> {
        atomic_write(
            &self.path.join("manifest.json"),
            &serde_json::to_vec_pretty(&self.manifest)?,
            None,
        )
    }

    pub(crate) fn snapshot_sessions(&mut self, plan: &SessionPlan) -> Result<()> {
        for edit in &plan.edits {
            self.snapshot(&edit.path, Some(&edit.expected), self.next_snapshot())?;
        }
        for path in &plan.snapshots {
            if !self.manifest.files.contains_key(path) {
                self.snapshot(path, None, self.next_snapshot())?;
            }
        }
        self.write_manifest()
    }

    fn snapshot(&mut self, path: &Path, expected: Option<&Signature>, item: usize) -> Result<()> {
        let before = signature(path)?;
        ensure!(
            expected.is_none_or(|info| *info == before),
            "file changed while planning: {}",
            path.display()
        );
        let info = fs::symlink_metadata(path)?;
        ensure!(
            info.is_file() && !linked(&info),
            "cannot restore missing or linked file: {}",
            path.display()
        );
        let name = format!("file-{item}");
        backup_file(path, &self.path.join(&name), false)?;
        ensure!(
            signature(path)? == before,
            "file changed while backing up: {}",
            path.display()
        );
        self.manifest.files.insert(
            path.to_owned(),
            SavedFile {
                backup: Some(name),
                sqlite: false,
                inode: Some(before.inode),
                generic: false,
                safe: None,
                written: None,
            },
        );
        Ok(())
    }

    pub(crate) fn set_folder_state(&mut self, folder: FolderState) -> Result<()> {
        self.manifest.folder = folder;
        self.write_manifest()
    }

    pub(crate) fn apply_sessions(
        &mut self,
        plan: &SessionPlan,
        locations: &Locations,
    ) -> Result<()> {
        // Snapshot every affected file before the first replacement or rename.
        for path in plan.edits.iter().map(|e| &e.path).chain(&plan.snapshots) {
            ensure!(
                self.manifest.files.contains_key(path),
                "missing snapshot: {}",
                path.display()
            );
        }
        let mut groups = BTreeMap::new();
        for edit in &plan.edits {
            let path = &edit.path;
            ensure!(
                plain(path, &locations.home, false)?,
                "cannot restore missing or linked file: {}",
                path.display()
            );
            let live = signature(path)?;
            let stable = if groups.contains_key(&edit.expected.inode) {
                live.same_content_metadata(&edit.expected) && live.inode == edit.expected.inode
            } else {
                live == edit.expected
            };
            ensure!(stable, "file changed before rewriting: {}", path.display());
            self.manifest.applied.push(path.clone());
            self.session_step(path)?;
            replace_file(
                path,
                &edit.content,
                Some(edit.expected.modified),
                &mut groups,
                Some(edit.expected.inode),
            )?;
        }
        for action in &plan.renames {
            let old = Path::new(&action[1]);
            self.manifest.renames.push(action.clone());
            self.session_step(old)?;
            if action[0] == "rename" {
                rename(old, Path::new(&action[2]))?;
            } else {
                fs::remove_dir(old)?;
            }
        }
        for link in &plan.links {
            self.manifest.links.push(link.clone());
            self.session_step(&link.1)?;
            retarget_link(&link.1, &link.3, link.4, true)?;
        }
        Ok(())
    }

    pub(crate) fn snapshot_apps(
        &mut self,
        plan: &AppPlan,
        worktrees: &Worktrees,
        locations: &Locations,
    ) -> Result<BTreeMap<PathBuf, Signature>> {
        self.manifest.owners.extend(plan.owners.iter().cloned());
        self.manifest.owners.sort();
        self.manifest.owners.dedup();
        self.manifest.worktrees = Some(
            std::iter::once(worktrees.repo.clone())
                .chain(worktrees.paths.iter().cloned())
                .collect(),
        );
        for edit in &plan.edits {
            let file = &edit.path;
            ensure!(
                !self.manifest.files.contains_key(file),
                "duplicate snapshot: {}",
                file.display()
            );
            let item = self.next_snapshot();
            match &edit.content {
                Content::Text {
                    expected,
                    bytes,
                    safe,
                } => {
                    if let Some(expected) = expected {
                        self.snapshot(file, Some(expected), item)?;
                    } else {
                        ensure!(
                            !lexists(file),
                            "file changed while planning: {}",
                            file.display()
                        );
                        self.manifest.files.insert(
                            file.clone(),
                            SavedFile {
                                backup: None,
                                sqlite: false,
                                inode: None,
                                generic: edit.generic,
                                safe: None,
                                written: None,
                            },
                        );
                    }
                    let entry = self.manifest.files.get_mut(file).unwrap();
                    entry.generic = edit.generic;
                    if let Some(value) = safe {
                        entry.safe = Some(value.clone());
                        entry.written = Some(format!("{:x}", Sha256::digest(bytes)));
                    }
                }
                Content::Sql(sql) => {
                    ensure!(
                        db_signature(file)? == sql.expected,
                        "file changed while planning: {}",
                        file.display()
                    );
                    let name = format!("file-{item}");
                    backup_file(file, &self.path.join(&name), true)?;
                    ensure!(
                        db_signature(file)? == sql.expected,
                        "file changed while backing up: {}",
                        file.display()
                    );
                    self.manifest.files.insert(
                        file.clone(),
                        SavedFile {
                            backup: Some(name),
                            sqlite: true,
                            inode: None,
                            generic: edit.generic,
                            safe: None,
                            written: None,
                        },
                    );
                }
            }
        }
        let mut refs = BTreeMap::new();
        for path in worktrees.refs(&locations.home)? {
            let expected = signature(&path)?;
            if !self.manifest.files.contains_key(&path) {
                self.snapshot(&path, Some(&expected), self.next_snapshot())?;
            }
            refs.insert(path, expected);
        }
        self.write_manifest()?;
        Ok(refs)
    }

    pub(crate) fn apply_apps(
        &mut self,
        plan: &mut AppPlan,
        locations: &Locations,
        items: &mut Vec<Value>,
    ) -> Result<()> {
        let mut groups = BTreeMap::new();
        for i in 0..plan.edits.len() {
            let edit = &plan.edits[i];
            let file = &edit.path;
            let actual = relocated(file, &plan.source, &plan.target);
            let base = restore_base(&actual, &plan.target, locations, edit.generic)?;
            ensure!(
                self.manifest.files.contains_key(file),
                "missing snapshot: {}",
                file.display()
            );
            match &edit.content {
                Content::Text {
                    expected, bytes, ..
                } => {
                    if let Some(expected) = expected {
                        ensure!(
                            plain(&actual, &base, false)?,
                            "cannot restore missing or linked file: {}",
                            actual.display()
                        );
                        let live = signature(&actual)?;
                        let stable = if actual != *file {
                            live.same_content_metadata(expected)
                        } else if groups.contains_key(&expected.inode) {
                            live.same_content_metadata(expected) && live.inode == expected.inode
                        } else {
                            live == *expected
                        };
                        ensure!(
                            stable,
                            "file changed before rewriting: {}",
                            actual.display()
                        );
                    } else {
                        ensure!(
                            plain(&base, &base, true)? && !lexists(&actual),
                            "file changed before rewriting: {}",
                            actual.display()
                        );
                    }
                    self.app_step(&edit.owner, file, &actual)?;
                    replace_file(
                        &actual,
                        bytes,
                        None,
                        &mut groups,
                        expected.as_ref().map(|sig| sig.inode),
                    )?;
                }
                Content::Sql(sql) => {
                    ensure!(
                        plain(&actual, &base, false)?,
                        "cannot restore missing or linked file: {}",
                        actual.display()
                    );
                    if !sql.write(&actual, || self.app_step(&edit.owner, file, &actual))? {
                        let note = "the app has the database open";
                        let owner = edit.owner.clone();
                        plan.manual_update(
                            &owner,
                            &actual,
                            note,
                            "Close the app and update the saved path.",
                        );
                        move_item(
                            items,
                            &owner,
                            actual.display(),
                            "skipped",
                            json!({"error": note, "needs_click": true}),
                        );
                        continue;
                    }
                }
            }
            move_item(items, &edit.owner, actual.display(), "updated", Value::Null);
        }
        Ok(())
    }

    pub(crate) fn repair_apps_worktrees(
        &mut self,
        worktrees: &Worktrees,
        refs: &BTreeMap<PathBuf, Signature>,
        items: &mut Vec<Value>,
    ) -> Result<Vec<PathBuf>> {
        let (source, target) = (&self.manifest.from, &self.manifest.to);
        let moved = worktrees.relocated(source, target);
        let mut actual_refs = Vec::new();
        for (file, expected) in refs {
            ensure!(
                self.manifest.files.contains_key(file),
                "missing snapshot: {}",
                file.display()
            );
            let actual = relocated(file, source, target);
            let parent = actual.parent().unwrap();
            ensure!(
                plain(&actual, parent, false)?,
                "cannot restore missing or linked file: {}",
                actual.display()
            );
            let live = signature(&actual)?;
            ensure!(
                if actual == *file {
                    live == *expected
                } else {
                    live.same_content_metadata(expected)
                },
                "file changed before rewriting: {}",
                actual.display()
            );
            self.manifest.journal.push(JournalEntry {
                app: "Git".into(),
                item: actual.clone(),
            });
            actual_refs.push(actual);
        }
        self.write_manifest()?;
        moved.repair()?;
        for file in actual_refs {
            move_item(items, "Git", file.display(), "updated", Value::Null);
        }
        Ok(moved.paths)
    }

    fn app_step(&mut self, owner: &str, file: &Path, actual: &Path) -> Result<()> {
        self.manifest.applied.push(file.to_owned());
        self.manifest.journal.push(JournalEntry {
            app: owner.to_owned(),
            item: actual.to_owned(),
        });
        self.write_manifest()
    }

    fn next_snapshot(&self) -> usize {
        let mut item = 0;
        while lexists(&self.path.join(format!("file-{item}"))) {
            item += 1;
        }
        item
    }

    fn session_step(&mut self, path: &Path) -> Result<()> {
        self.manifest.journal.push(JournalEntry {
            app: "Claude transcripts".into(),
            item: path.to_owned(),
        });
        self.write_manifest()
    }
}

pub(super) fn sidecar(path: &Path, suffix: &str) -> PathBuf {
    let mut name = path.as_os_str().to_owned();
    name.push(suffix);
    PathBuf::from(name)
}

pub(super) fn db_signature(path: &Path) -> Result<[Option<Signature>; 2]> {
    fn inspect(path: &Path) -> Result<Option<Signature>> {
        match fs::symlink_metadata(path) {
            Ok(info) => {
                ensure!(
                    info.is_file() && !linked(&info),
                    "not a regular database file: {}",
                    path.display()
                );
                Ok(Some(signature(path)?))
            }
            Err(error) if missing(&error) => Ok(None),
            Err(error) => Err(error.into()),
        }
    }
    inspect(&sidecar(path, "-shm"))?;
    Ok([inspect(path)?, inspect(&sidecar(path, "-wal"))?])
}

fn copy_database(source: &Connection, target: &mut Connection) -> Result<()> {
    let backup = SqlBackup::new(source, target)?;
    let deadline = std::time::Instant::now() + Duration::from_secs(5);
    loop {
        use rusqlite::backup::StepResult;
        match backup.step(128)? {
            StepResult::Done => return Ok(()),
            StepResult::More => continue,
            _ if std::time::Instant::now() < deadline => {
                std::thread::sleep(Duration::from_millis(10))
            }
            _ => bail!("database is locked"),
        }
    }
}

pub(super) fn with_database_snapshot<T>(
    path: &Path,
    expected: &[Option<Signature>; 2],
    use_snapshot: impl FnOnce(Connection) -> Result<T>,
) -> Result<T> {
    let temp = Scratch::new(&std::env::temp_dir(), "frugale-db-")?;
    let copy = temp.0.join(path.file_name().unwrap());
    copy_file(path, &copy)?;
    if expected[1].is_some() {
        copy_file(&sidecar(path, "-wal"), &sidecar(&copy, "-wal"))?;
    }
    ensure!(
        db_signature(path)? == *expected,
        "database changed while reading: {}",
        path.display()
    );
    use_snapshot(Connection::open(copy)?)
}

fn backup_file(path: &Path, target: &Path, sqlite: bool) -> Result<()> {
    if !sqlite {
        copy_file(path, target)?;
        return Ok(());
    }
    with_database_snapshot(path, &db_signature(path)?, |source| {
        let mut destination = Connection::open(target)?;
        copy_database(&source, &mut destination)
    })?;
    set_stat(path, target)?;
    Ok(())
}

fn replace_file(
    path: &Path,
    content: &[u8],
    modified: Option<SystemTime>,
    groups: &mut BTreeMap<[u128; 2], PathBuf>,
    group: Option<[u128; 2]>,
) -> Result<()> {
    if let Some(first) = group.and_then(|id| groups.get(&id)) {
        let stage = Scratch::new(path.parent().unwrap(), ".frugale-link-")?;
        let staged = stage.0.join("file");
        fs::hard_link(first, &staged)?;
        fs::rename(staged, path)?;
    } else {
        atomic_write(path, content, modified)?;
        if let Some(id) = group {
            groups.insert(id, path.to_owned());
        }
    }
    Ok(())
}

fn remove_safe_directory(raw: &[u8], value: &str) -> Result<Vec<u8>> {
    let mut lines: Vec<_> = std::str::from_utf8(raw)?.split_inclusive('\n').collect();
    let mut safe = false;
    let mut found = None;
    for (i, line) in lines.iter().enumerate() {
        let bare = line.trim_start_matches('\u{feff}').trim_start();
        if let Some((section, _)) = bare.strip_prefix('[').and_then(|s| s.split_once(']')) {
            safe = section.eq_ignore_ascii_case("safe");
        }
        if let Some((key, text)) = line.split_once('=') {
            if safe
                && key
                    .trim_matches([' ', '\t'])
                    .eq_ignore_ascii_case("directory")
            {
                let text = text
                    .trim_end_matches(['\r', '\n'])
                    .trim_matches([' ', '\t']);
                let text = if text.len() >= 2 && text.starts_with('"') && text.ends_with('"') {
                    text[1..text.len() - 1]
                        .replace("\\\\", "\\")
                        .replace("\\\"", "\"")
                } else {
                    text.to_owned()
                };
                if text == value {
                    found = Some(i);
                }
            }
        }
    }
    if let Some(i) = found {
        lines.remove(i);
        if i > 0
            && lines[i - 1].trim_start_matches('\u{feff}').trim() == "[safe]"
            && (i == lines.len() || lines[i].trim_start().starts_with('['))
        {
            lines.remove(i - 1);
        }
    }
    Ok(lines.concat().into_bytes())
}

fn restore_saved(
    backup: &Path,
    entry: &SavedFile,
    file: &Path,
    groups: &mut BTreeMap<[u128; 2], PathBuf>,
) -> Result<()> {
    if let Some(value) = &entry.safe {
        let current = fs::read(file)?;
        let written = format!("{:x}", Sha256::digest(&current));
        if entry.written.as_ref() != Some(&written) {
            return atomic_write(file, &remove_safe_directory(&current, value)?, None);
        }
    }
    let Some(name) = &entry.backup else {
        fs::remove_file(file).or_else(|error| if missing(&error) { Ok(()) } else { Err(error) })?;
        return Ok(());
    };
    let saved = backup.join(name);
    if entry.sqlite {
        let source = Connection::open_with_flags(saved, OpenFlags::SQLITE_OPEN_READ_ONLY)?;
        let mut destination = Connection::open_with_flags(file, OpenFlags::SQLITE_OPEN_READ_WRITE)?;
        copy_database(&source, &mut destination)?;
    } else {
        replace_file(
            file,
            &fs::read(&saved)?,
            Some(fs::metadata(&saved)?.modified()?),
            groups,
            entry.inode,
        )?;
        set_stat(&saved, file)?;
    }
    Ok(())
}

pub(super) fn generic_root(name: &str, home: bool) -> bool {
    let lower = name.to_lowercase();
    !matches!(
        lower.as_str(),
        "frugale deck"
            | "jetbrains"
            | "antigravity"
            | "code"
            | "cursor"
            | "codex"
            | "modrinthapp"
            | "vs 2019"
            | "github desktop"
            | "githubdesktop"
    ) && (!home
        || name.starts_with('.')
            && ![".claude", ".frugal", ".codex", ".git"]
                .iter()
                .any(|s| lower.starts_with(s)))
}

fn restore_base(
    path: &Path,
    project: &Path,
    locations: &Locations,
    generic: bool,
) -> Result<PathBuf> {
    let invalid = || anyhow!("invalid restore path: {}", path.display());
    if has_parent(path) {
        return Err(invalid());
    }
    if path
        .parent()
        .is_some_and(|p| path_key(p) == path_key(&project.join(".idea")))
        && path
            .extension()
            .is_some_and(|s| s.eq_ignore_ascii_case("xml"))
    {
        return Ok(project.to_owned());
    }
    let home = &locations.home;
    if let Some(rest) = relative(path, home) {
        let parts: Vec<_> = rest.iter().filter_map(|s| s.to_str()).collect();
        if matches!(
            parts.as_slice(),
            [".claude.json" | ".gitconfig"] | [".codex", ".codex-global-state.json"]
        ) || deck_tail(rest)
            .is_some_and(|p| p == Path::new("deck.db") || p == Path::new("settings.json"))
            || matches!(parts.as_slice(), [config, file] if {
                let key = path_key(Path::new(config));
                (key == ".claude" || key.starts_with(".claude-")) && path_key(Path::new(file)) == ".claude.json"
            } || *config == ".codex" && file.starts_with("state_") && file.ends_with(".sqlite"))
            || matches!(parts.as_slice(), [".codex", "sessions", file @ ..] if file.last().is_some_and(|p| p.ends_with(".jsonl")))
            || claude_session(path, home)?
        {
            return Ok(home.clone());
        }
    }
    let [roaming, local] = locations.app_config_roots()?;
    if let Some(rest) = relative(path, &roaming) {
        let parts: Vec<_> = rest.iter().filter_map(|s| s.to_str()).collect();
        if matches!(
            parts.as_slice(),
            ["ModrinthApp", "app.db"]
                | [
                    "JetBrains",
                    _,
                    "options",
                    "recentProjects.xml" | "trusted-paths.xml" | "recentSolutions.xml"
                ]
                | [
                    "Antigravity" | "Code" | "Cursor",
                    "User",
                    "globalStorage",
                    "state.vscdb" | "storage.json"
                ]
                | [
                    "Antigravity" | "Code" | "Cursor",
                    "User",
                    "workspaceStorage",
                    _,
                    "workspace.json"
                ]
        ) {
            return Ok(roaming);
        }
    }
    if let Some(rest) = relative(path, &local) {
        let parts: Vec<_> = rest.iter().filter_map(|s| s.to_str()).collect();
        if matches!(parts.as_slice(), ["Microsoft", "VisualStudio", version, "ApplicationPrivateSettings.xml"] if version.starts_with("16.0_"))
        {
            return Ok(local);
        }
    }
    if generic {
        for base in [&roaming, &local, home] {
            if let Some(rest) = relative(path, base) {
                let mut components = rest.components();
                let first = components.next().and_then(|p| p.as_os_str().to_str());
                if (2..=4).contains(&rest.components().count())
                    && first.is_some_and(|s| generic_root(s, base == home))
                    && plain(path, base, false)?
                {
                    let mut header = Vec::new();
                    fs::File::open(path)?.take(16).read_to_end(&mut header)?;
                    if matches!(super::scan::format(components.as_path(), &header), "sqlite" | "text") {
                        return Ok(base.clone());
                    }
                }
            }
        }
    }
    Err(invalid())
}

pub(crate) trait UndoHooks {
    fn check_apps(&mut self, owners: &[String]) -> Result<Vec<String>>;
    fn discover_worktrees(&mut self, moved: &Path) -> Result<(PathBuf, Vec<PathBuf>)>;
    fn repair_worktrees(&mut self, repo: &Path, worktrees: &[PathBuf]) -> Result<()>;
}

#[derive(Serialize)]
pub(crate) struct UndoReport {
    pub from: PathBuf,
    pub to: PathBuf,
    pub changed: Vec<UndoChange>,
    pub skipped: Vec<String>,
    pub manual: Vec<Value>,
    pub backup: PathBuf,
    pub blockers: Vec<String>,
    pub recreated_links: Vec<RecreatedLink>,
    pub repaired_worktrees: Vec<PathBuf>,
}

#[derive(Serialize)]
pub(crate) struct UndoChange {
    file: PathBuf,
    count: usize,
}

pub(crate) fn undo(
    locations: &Locations,
    time: &str,
    cwd: &Path,
    hooks: &mut impl UndoHooks,
) -> Result<UndoReport> {
    ensure!(valid_timestamp(time), "invalid backup timestamp: {time}");
    let backups = backup_root(locations)?;
    let path = backups.join(time);
    let manifest_path = path.join("manifest.json");
    ensure!(
        plain(&manifest_path, &backups, false)?,
        "move backup not found: {}",
        path.display()
    );
    let _lock = lock_state(locations, Duration::from_secs(5))?;
    let manifest: Manifest = serde_json::from_slice(&fs::read(&manifest_path)?)?;
    let mut backup = Backup { path, manifest };
    ensure!(!backup.manifest.undone, "move already undone: {time}");
    let source = backup.manifest.from.clone();
    let target = backup.manifest.to.clone();
    for path in [&source, &target] {
        ensure!(
            path.is_absolute()
                && path
                    .parent()
                    .is_some_and(|p| resolve(p).is_ok_and(|r| path_key(&r) == path_key(p))),
            "move backup paths are no longer safe"
        );
    }
    let folder = backup.manifest.folder.started() && !lexists(&source);
    ensure!(
        !(lexists(&source) && lexists(&target) && backup.manifest.folder.finished()),
        "original directory still exists: {}. Move it aside before undoing",
        source.display()
    );
    if folder {
        ensure!(
            target.is_dir() && !linked(&fs::symlink_metadata(&target)?),
            "moved folder not found: {}",
            target.display()
        );
        ensure!(
            relative(&resolve(cwd)?, &target).is_none(),
            "current directory is inside the source: {}",
            target.display()
        );
    }
    let mut blockers = hooks.check_apps(&backup.manifest.owners)?;
    let renamed: BTreeMap<_, _> = backup
        .manifest
        .renames
        .iter()
        .filter_map(|action| {
            if let [op, old, new] = action.as_slice() {
                if op == "rename" {
                    return Some((PathBuf::from(old), PathBuf::from(new)));
                }
            }
            None
        })
        .collect();
    let mut transcripts = BTreeSet::new();
    for file in &backup.manifest.applied {
        if claude_session(file, &locations.home)? {
            transcripts.insert(file.clone());
            let parent = file.parent().unwrap();
            transcripts.insert(renamed.get(file).cloned().unwrap_or_else(|| {
                renamed
                    .get(parent)
                    .map_or(parent, PathBuf::as_path)
                    .join(file.file_name().unwrap())
            }));
        }
    }
    let cutoff = SystemTime::now() - Duration::from_secs(180);
    let mut active = Vec::new();
    for path in transcripts {
        if plain(&path, &locations.home, false)? && fs::metadata(&path)?.modified()? >= cutoff {
            let account = path.ancestors().nth(3).unwrap_or(&path);
            active.push(format!("{} ({})", session_id(&path), account.display()));
        }
    }
    if !active.is_empty() {
        blockers.push(format!(
            "close active Claude Code sessions: {}",
            active.join(", ")
        ));
    }
    if let Some(message) = blockers.first() {
        bail!("{message}");
    }

    let mut repo = source.clone();
    let mut worktrees = Vec::new();
    if let Some(paths) = &backup.manifest.worktrees {
        if let Some((first, rest)) = paths.split_first() {
            ensure!(
                paths.iter().all(|p| p.is_absolute() && !has_parent(p)),
                "invalid Git worktree paths in move backup"
            );
            repo = first.clone();
            worktrees = rest.to_vec();
        }
    }
    if folder {
        let entries = tree(&target, None)?;
        link_targets(&target, &source, &entries, &mut blockers);
        if backup.manifest.worktrees.is_none() {
            let (moved, moved_trees) = hooks.discover_worktrees(&target)?;
            repo = relocated(&moved, &target, &source);
            worktrees = moved_trees
                .iter()
                .map(|p| relocated(p, &target, &source))
                .collect();
        }
        if let Some(message) = blockers.first() {
            bail!("{message}");
        }
        check_windows_locks(&target, &entries)?;
    }
    while let Some(action) = backup.manifest.renames.last() {
        let [op, old, rest @ ..] = action.as_slice() else {
            bail!("invalid Claude restore operation")
        };
        let old = Path::new(old);
        check_claude(old, locations, "path")?;
        match (op.as_str(), rest) {
            ("rmdir", []) => match fs::create_dir(old) {
                Err(error)
                    if error.kind() == io::ErrorKind::AlreadyExists
                        && plain(old, &locations.home, true)? => {}
                result => result?,
            },
            ("rename", [new]) => {
                let new = Path::new(new);
                check_claude(new, locations, "path")?;
                if lexists(new) {
                    rename(new, old)?;
                } else {
                    ensure!(
                        lexists(old),
                        "cannot undo missing Claude entry: {}",
                        new.display()
                    );
                }
            }
            _ => bail!("invalid Claude restore operation: {op}"),
        }
        backup.manifest.renames.pop();
        backup.write_manifest()?;
    }
    while let Some((link, _, old_target, _, junction)) = backup.manifest.links.last() {
        check_claude(link, locations, "link")?;
        if fs::read_link(link)? != *old_target {
            retarget_link(link, old_target, *junction, true)?;
        }
        backup.manifest.links.pop();
        backup.write_manifest()?;
    }
    let mut groups = BTreeMap::new();
    for name in &backup.manifest.applied {
        let entry = backup
            .manifest
            .files
            .get(name)
            .ok_or_else(|| anyhow!("missing backup entry: {}", name.display()))?;
        if let Some(filename) = &entry.backup {
            ensure!(
                filename
                    .strip_prefix("file-")
                    .is_some_and(|n| !n.is_empty() && n.bytes().all(|b| b.is_ascii_digit())),
                "invalid backup filename: {filename}"
            );
        }
        let file = if folder {
            relocated(name, &source, &target)
        } else {
            name.clone()
        };
        let base = restore_base(
            &file,
            if folder { &target } else { &source },
            locations,
            entry.generic,
        )?;
        let saved_is_safe = match &entry.backup {
            Some(filename) => plain(&backup.path.join(filename), &backup.path, false)?,
            None => true,
        };
        // A retry after deleting a file created by the move already completed this restore.
        let previous = backup.path.join(format!(
            "before-undo-{}",
            entry.backup.as_deref().unwrap_or("created-gitconfig")
        ));
        if entry.backup.is_none() && !lexists(&file) && plain(&previous, &backup.path, false)? {
            continue;
        }
        ensure!(
            plain(&file, &base, false)? && saved_is_safe,
            "cannot restore missing or linked file: {}",
            file.display()
        );
        if !previous.exists() {
            let temp = Scratch::new(&std::env::temp_dir(), "frugale-undo-")?;
            let staged = temp.0.join(previous.file_name().unwrap());
            backup_file(&file, &staged, entry.sqlite)?;
            atomic_write(&previous, &fs::read(&staged)?, None)?;
        }
        if entry.sqlite {
            db_signature(&file)?;
        }
        restore_saved(&backup.path, entry, &file, &mut groups)?;
    }
    let mut links = Default::default();
    let mut cross_drive = false;
    let mut warning = None;
    let mut leftover = None;
    if folder {
        let entries = tree(&target, None)?;
        links = link_targets(&target, &source, &entries, &mut blockers);
        if let Some(message) = blockers.first() {
            bail!("{message}");
        }
        cross_drive = move_folder(&target, &source, &entries, &links, |_| Ok(()), |_| Ok(()))?;
        warning = log_move(locations, &target, &source);
        if backup.manifest.folder.started() && source.is_dir() {
            hooks.repair_worktrees(&repo, &worktrees)?;
        }
        if cross_drive {
            leftover = cleanup_source(&target, &source, &entries);
        }
    } else if backup.manifest.folder.started() && source.is_dir() {
        hooks.repair_worktrees(&repo, &worktrees)?;
    }
    let update_index = backup.manifest.folder.finished() || folder;
    if update_index {
        restore_index(locations, &source, &target, &backup.manifest.index)?;
    }
    backup.manifest.undone = true;
    backup.write_manifest()?;
    let mut changed: Vec<_> = backup
        .manifest
        .applied
        .iter()
        .map(|file| UndoChange {
            file: file.clone(),
            count: 0,
        })
        .collect();
    if update_index {
        changed.push(UndoChange {
            file: locations.index(),
            count: 0,
        });
    }
    Ok(UndoReport {
        from: target,
        to: source.clone(),
        changed,
        skipped: [leftover, warning].into_iter().flatten().collect(),
        manual: Vec::new(),
        backup: backup.path,
        blockers: Vec::new(),
        recreated_links: recreated_links(&source, &links, cross_drive),
        repaired_worktrees: worktrees,
    })
}

fn check_claude(path: &Path, locations: &Locations, kind: &str) -> Result<()> {
    ensure!(
        !has_parent(path)
            && claude_entry(path, &locations.home)?
            && plain(path.parent().unwrap(), &locations.home, true)?,
        "invalid Claude restore {kind}: {}",
        path.display()
    );
    Ok(())
}
