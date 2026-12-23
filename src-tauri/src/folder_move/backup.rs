use super::apps::{move_item, AppPlan, Content};
use super::filesystem::{
    atomic_write, check_windows_locks, cleanup_source, copy_file, link_targets, linked,
    recreated_links, rename, retarget_link, set_stat, signature, tree, RecreatedLink, Scratch,
    Signature, Tree,
};
use super::git::Worktrees;
use super::job::Job;
use super::registry::{
    backup_root, indexed_rows, lock_state, log_move, moved_root, restore_index, timestamp,
    update_registry, State,
};
use super::sessions::{claude_entry, claude_session, deck_tail, session_id, SessionPlan};
use super::{
    has_parent, lexists, missing, one_line, path_key, plain, relative, relocated, resolve,
    Locations, MoveRequest, Progress,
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
use std::sync::Arc;
use std::time::{Duration, SystemTime};

use super::filesystem::{self, FolderPlan, Layout};
use super::restart;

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
    // The projects root before and after, when the move carried it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    root: Option<(PathBuf, PathBuf)>,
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
    #[serde(default, skip_serializing_if = "Option::is_none")]
    layout: Option<SavedLayout>,
    #[serde(flatten)]
    extra: BTreeMap<String, Value>,
}

#[derive(Serialize, Deserialize)]
struct SavedLayout {
    destination: bool,
    published: Option<(Signature, Tree)>,
    #[serde(default)]
    snapshots: BTreeMap<String, (Signature, Tree)>,
    #[serde(default)]
    restored: bool,
    #[serde(default)]
    groups: BTreeMap<String, PathBuf>,
}

pub(crate) struct Backup {
    pub path: PathBuf,
    manifest: Manifest,
    active: Option<JournalEntry>,
    rollback: Vec<Reverse>,
}

enum Reverse {
    Unchanged,
    File(PathBuf),
    Rename(Vec<String>),
    Link(PathBuf, PathBuf, bool, bool),
    Folder,
    Parked,
    Layout,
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
        let path = backup_root(locations)?.join(timestamp()?);
        let mut backup = Self::create_at(source, target, data, path)?;
        backup.snapshot_index(&locations.index())?;
        Ok(backup)
    }

    pub(super) fn create_at(
        source: &Path,
        target: &Path,
        data: &State,
        path: PathBuf,
    ) -> Result<Self> {
        fs::create_dir_all(path.parent().unwrap())?;
        fs::create_dir(&path)?;
        let backup = Self {
            path,
            manifest: Manifest {
                from: source.to_owned(),
                to: target.to_owned(),
                files: BTreeMap::new(),
                owners: Vec::new(),
                index: indexed_rows(data, source, target),
                root: moved_root(&data.root, source, target).map(|new| (data.root.clone(), new)),
                folder: FolderState::Done(false),
                applied: Vec::new(),
                renames: Vec::new(),
                links: Vec::new(),
                worktrees: Some(vec![source.to_owned()]),
                journal: Vec::new(),
                undone: false,
                layout: None,
                extra: BTreeMap::new(),
            },
            active: None,
            rollback: Vec::new(),
        };
        backup.write_manifest()?;
        Ok(backup)
    }

    fn snapshot_index(&mut self, index: &Path) -> Result<()> {
        if index.is_file() {
            let expected = signature(index)?;
            backup_file(index, &self.path.join("projects.json"), false)?;
            ensure!(
                signature(index)? == expected,
                "file changed while backing up: {}",
                index.display()
            );
            self.manifest.files.insert(
                index.to_owned(),
                SavedFile {
                    backup: Some("projects.json".into()),
                    sqlite: false,
                    inode: None,
                    generic: false,
                    safe: None,
                    written: None,
                },
            );
            self.write_manifest()?;
        }
        Ok(())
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
        self.apply_session_edits(plan, locations)?;
        self.apply_session_moves(plan)
    }

    fn apply_session_edits(&mut self, plan: &SessionPlan, locations: &Locations) -> Result<()> {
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
            self.set_active("Claude transcripts", path);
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
            self.step("Claude transcripts", path, Reverse::File(path.clone()))?;
            replace_file(
                path,
                &edit.content,
                Some(edit.expected.modified),
                &mut groups,
                Some(edit.expected.inode),
            )?;
        }
        Ok(())
    }

    fn apply_session_moves(&mut self, plan: &SessionPlan) -> Result<()> {
        for action in &plan.renames {
            let old = Path::new(&action[1]);
            self.manifest.renames.push(action.clone());
            self.step("Claude transcripts", old, Reverse::Unchanged)?;
            if action[0] == "rename" {
                rename(old, Path::new(&action[2]))?;
            } else {
                fs::remove_dir(old)?;
            }
            *self.rollback.last_mut().unwrap() = Reverse::Rename(action.clone());
        }
        for link in &plan.links {
            self.manifest.links.push(link.clone());
            self.step(
                "Claude transcripts",
                &link.1,
                Reverse::Link(link.1.clone(), link.2.clone(), link.4, true),
            )?;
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
        self.apply_apps_with_layout(plan, locations, items, None)
    }

    fn apply_apps_with_layout(
        &mut self,
        plan: &mut AppPlan,
        locations: &Locations,
        items: &mut Vec<Value>,
        layout: Option<&Layout>,
    ) -> Result<()> {
        let mut groups = BTreeMap::new();
        for i in 0..plan.edits.len() {
            let edit = &plan.edits[i];
            let file = &edit.path;
            let actual = layout.map_or_else(
                || relocated(file, &plan.source, &plan.target),
                |layout| layout.relocate(file, &plan.source, &plan.target),
            );
            self.set_active(&edit.owner, &actual);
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
                        ensure!(
                            plan.group_folders.is_empty() || edit.owner != "Frugale Deck",
                            "the group index is busy"
                        );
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
        let source = self.manifest.from.clone();
        let target = self.manifest.to.clone();
        let moved = worktrees.relocated(&source, &target);
        let mut actual_refs = Vec::new();
        for (file, expected) in refs {
            ensure!(
                self.manifest.files.contains_key(file),
                "missing snapshot: {}",
                file.display()
            );
            let actual = relocated(file, &source, &target);
            self.set_active("Git", &actual);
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
            actual_refs.push((file, actual));
        }
        let before = self.rollback.len();
        for (file, actual) in &actual_refs {
            if let Err(error) = self.step("Git", actual, Reverse::File((*file).clone())) {
                self.rollback.truncate(before);
                return Err(error);
            }
        }
        moved.repair()?;
        for (_, file) in actual_refs {
            move_item(items, "Git", file.display(), "updated", Value::Null);
        }
        Ok(moved.paths)
    }

    fn app_step(&mut self, owner: &str, file: &Path, actual: &Path) -> Result<()> {
        self.manifest.applied.push(file.to_owned());
        self.step(owner, actual, Reverse::File(file.to_owned()))
    }

    fn next_snapshot(&self) -> usize {
        let mut item = 0;
        while lexists(&self.path.join(format!("file-{item}"))) {
            item += 1;
        }
        item
    }

    fn set_active(&mut self, app: &str, item: &Path) {
        self.active = Some(JournalEntry {
            app: app.to_owned(),
            item: item.to_owned(),
        });
    }

    fn step(&mut self, app: &str, item: &Path, reverse: Reverse) -> Result<()> {
        self.set_active(app, item);
        self.manifest.journal.push(JournalEntry {
            app: app.to_owned(),
            item: item.to_owned(),
        });
        if let Err(error) = self.write_manifest() {
            self.manifest.journal.pop();
            return Err(error);
        }
        self.rollback.push(reverse);
        Ok(())
    }

    pub(super) fn copied_bytes(&self) -> Result<u64> {
        let mut size = 0;
        if self.manifest.layout.is_some() {
            for name in ["source", "destination"] {
                let path = self.path.join(name);
                if plain(&path, &self.path, true)? {
                    size += tree(&path, None)?
                        .values()
                        .filter(|info| info.is_regular_file())
                        .map(|info| info.size)
                        .sum::<u64>();
                }
            }
        }
        self.manifest.files.values().try_fold(size, |size, entry| {
            Ok(size
                + match &entry.backup {
                    Some(name) => fs::metadata(self.path.join(name))?.len(),
                    None => 0,
                })
        })
    }
}

struct FolderChanges {
    published: bool,
    copied: Option<Tree>,
    target_inode: Option<[u128; 2]>,
    parked: Option<PathBuf>,
    new_parents: Vec<PathBuf>,
    layout_parks: Vec<(PathBuf, PathBuf, bool)>,
}

impl FolderChanges {
    fn reverse_parked(
        &mut self,
        source: &Path,
        folder: &FolderPlan,
        skipped: &mut Vec<String>,
    ) -> Result<()> {
        if let Some(parked) = &self.parked {
            match filesystem::require_unchanged_tree(parked, &folder.entries) {
                Ok(()) => {
                    rename(parked, source)?;
                    self.parked = None;
                }
                Err(error) => skipped.push(one_line(format!(
                    "original copy remains at {}: {error}",
                    parked.display()
                ))),
            }
        }
        Ok(())
    }

    fn reverse_folder(
        &self,
        source: &Path,
        target: &Path,
        folder: &FolderPlan,
        complete: bool,
        skipped: &mut Vec<String>,
        progress: &mut Progress<'_>,
    ) -> Result<()> {
        if let Some(copied) = &self.copied {
            ensure!(complete, "verified copy kept at {}", target.display());
            ensure!(
                plain(target, target, true)? && self.target_inode == Some(signature(target)?.inode),
                "destination changed during move: {}",
                target.display()
            );
            if self.parked.is_some() {
                ensure!(
                    !lexists(source),
                    "original path is occupied: {}",
                    source.display()
                );
                let entries = tree(target, None)?;
                ensure!(
                    copied
                        .iter()
                        .all(|(path, before)| entries.get(path).is_some_and(|after| {
                            if before.is_directory() {
                                after.inode == before.inode
                            } else {
                                after == before
                            }
                        })),
                    "verified copy changed during rollback: {}",
                    target.display()
                );
                let mut blockers = Vec::new();
                let links = link_targets(target, source, &entries, &mut blockers);
                ensure!(blockers.is_empty(), "{}", blockers.join("\n"));
                filesystem::copy_project(target, source, &entries, &links, progress)?;
                for (path, link) in &folder.links {
                    restore_link(
                        &source.join(path),
                        &link.original,
                        link.junction,
                        link.directory,
                    )?;
                }
            } else {
                ensure!(
                    plain(source, source, true)?,
                    "original folder is missing: {}",
                    source.display()
                );
            }
            skipped.extend(filesystem::remove_copied(target, copied));
            ensure!(!lexists(target), "copy remains at {}", target.display());
        } else if self.published {
            ensure!(
                plain(target, target, true)? && self.target_inode == Some(signature(target)?.inode),
                "destination changed during move: {}",
                target.display()
            );
            rename(target, source)?;
        }
        for parent in &self.new_parents {
            if parent.is_dir() {
                fs::remove_dir(parent)?;
            }
        }
        Ok(())
    }
}

fn restore_link(path: &Path, target: &Path, junction: bool, directory: bool) -> Result<()> {
    if !lexists(path) {
        filesystem::create_link(path, target, junction, directory, path)?;
    } else if fs::read_link(path)? != target {
        retarget_link(path, target, junction, directory)?;
    }
    Ok(())
}

impl Backup {
    fn rollback_move(
        &mut self,
        folder: &FolderPlan,
        changes: &mut FolderChanges,
        skipped: &mut Vec<String>,
        items: &mut Vec<Value>,
        progress: &mut Progress<'_>,
    ) -> bool {
        let mut complete = true;
        let mut groups = BTreeMap::new();
        let (source, target) = (&self.manifest.from, &self.manifest.to);
        let changed = !self.rollback.is_empty();
        for (entry, reverse) in self
            .manifest
            .journal
            .iter()
            .zip(self.rollback.drain(..))
            .rev()
        {
            let result = (|| -> Result<()> {
                match reverse {
                    Reverse::Unchanged => Ok(()),
                    Reverse::Folder => {
                        changes.reverse_folder(source, target, folder, complete, skipped, progress)
                    }
                    Reverse::Parked => changes.reverse_parked(source, folder, skipped),
                    Reverse::Layout => {
                        if changes.published {
                            ensure!(complete, "published project kept at {}", target.display());
                            ensure!(
                                changes.target_inode == Some(signature(target)?.inode),
                                "destination changed during move: {}",
                                target.display()
                            );
                            let kept = layout_park(target, "failed", &self.path);
                            rename(target, &kept)?;
                            skipped.push(format!("published project kept at {}", kept.display()));
                        }
                        for (original, parked, _) in changes.layout_parks.iter().rev() {
                            rename(parked, original)?;
                        }
                        Ok(())
                    }
                    Reverse::Link(path, old, junction, directory) => {
                        restore_link(&path, &old, junction, directory)
                    }
                    Reverse::Rename(action) => {
                        let old = Path::new(&action[1]);
                        if action[0] == "rmdir" {
                            fs::create_dir(old)?;
                        } else {
                            rename(Path::new(&action[2]), old)?;
                        }
                        Ok(())
                    }
                    Reverse::File(file) => {
                        let parent = entry.item.parent().unwrap();
                        ensure!(
                            path_key(&resolve(parent)?) == path_key(parent),
                            "unsafe restore path: {}",
                            entry.item.display()
                        );
                        if lexists(&entry.item) {
                            ensure!(
                                plain(&entry.item, parent, false)?,
                                "cannot restore linked or non-file path: {}",
                                entry.item.display()
                            );
                        }
                        let absent = SavedFile {
                            backup: None,
                            sqlite: false,
                            inode: None,
                            generic: false,
                            safe: None,
                            written: None,
                        };
                        restore_saved(
                            &self.path,
                            self.manifest.files.get(&file).unwrap_or(&absent),
                            &entry.item,
                            &mut groups,
                        )?;
                        if let (Some(copied), Some(relative)) =
                            (&mut changes.copied, relative(&entry.item, target))
                        {
                            if let Some(before) = copied.get_mut(relative) {
                                *before = signature(&entry.item)?;
                            }
                        }
                        Ok(())
                    }
                }
            })();
            let (status, extra) = match result {
                Ok(()) => ("restored", Value::Null),
                Err(error) => {
                    complete = false;
                    ("failed", json!({"error": one_line(error)}))
                }
            };
            move_item(items, &entry.app, entry.item.display(), status, extra);
        }
        if complete {
            self.manifest.undone = true;
            if let Err(error) = self.write_manifest() {
                skipped.push(one_line(format!(
                    "could not record rollback in the backup: {error}"
                )));
            }
        }
        complete && changed
    }

    fn publish_layout(
        &mut self,
        layout: &Layout,
        groups: &BTreeMap<String, PathBuf>,
        folder: &FolderPlan,
        changes: &mut FolderChanges,
        progress: &mut Progress<'_>,
    ) -> Result<()> {
        let (source, target) = (self.manifest.from.clone(), self.manifest.to.clone());
        let source_root = signature(&source)?;
        layout.check_destination(&target)?;
        fs::create_dir_all(target.parent().unwrap())?;
        let temp = Scratch::new(target.parent().unwrap(), ".frugale-move-")?;
        let staged = temp.0.join("project");
        let mut copies = 1 + usize::from(filesystem::different_volume(&source, &self.path)?);
        if layout.destination.is_some() {
            copies += usize::from(filesystem::different_volume(&target, &self.path)?);
        }
        let mut copy = 0;
        progress.copy_band(copy, copies);
        layout.stage(&source, &target, &staged, folder, progress)?;
        let mut originals = vec![(&source, "source", &folder.entries)];
        if let Some(entries) = &layout.destination {
            originals.insert(0, (&target, "destination", entries));
        }
        let mut parks = Vec::new();
        for (original, name, entries) in originals {
            ensure!(
                plain(original, original, true)?,
                "unsafe project folder: {}",
                original.display()
            );
            check_windows_locks(original, entries)?;
            let snapshot = self.path.join(name);
            let copied = filesystem::different_volume(original, &self.path)?;
            let parked = if copied {
                copy += 1;
                progress.copy_band(copy, copies);
                filesystem::snapshot_tree(original, &snapshot, entries, progress)?;
                layout_park(original, name, &self.path)
            } else {
                snapshot
            };
            parks.push((original, name, parked, copied, entries));
        }
        self.manifest.layout = Some(SavedLayout {
            destination: layout.destination.is_some(),
            published: None,
            snapshots: BTreeMap::new(),
            restored: false,
            groups: groups.clone(),
        });
        self.step("Project", &target, Reverse::Layout)?;
        layout.check_destination(&target)?;
        ensure!(
            signature(&source)? == source_root,
            "source changed while preparing the move"
        );
        for (original, name, parked, copied, entries) in parks {
            filesystem::require_unchanged_tree(original, entries)?;
            rename(original, &parked)?;
            changes
                .layout_parks
                .push((original.clone(), parked, copied));
            let snapshot = self.path.join(name);
            self.manifest
                .layout
                .as_mut()
                .unwrap()
                .snapshots
                .insert(name.into(), (signature(&snapshot)?, tree(&snapshot, None)?));
        }
        self.write_manifest()?;
        let inode = signature(&staged)?.inode;
        rename(&staged, &target)?;
        changes.target_inode = Some(inode);
        changes.published = true;
        Ok(())
    }

    pub(super) fn execute(
        &mut self,
        plan: &mut AppPlan,
        sessions: &SessionPlan,
        worktrees: &Worktrees,
        folder: &FolderPlan,
        layout: Option<&Layout>,
        data: State,
        locations: &Locations,
        from_deck: bool,
        items: &mut Vec<Value>,
        progress: &mut Progress<'_>,
    ) -> (bool, bool, bool, u64) {
        let (source, target) = (plan.source.clone(), plan.target.clone());
        let mut changes = FolderChanges {
            published: false,
            layout_parks: Vec::new(),
            copied: None,
            target_inode: None,
            parked: None,
            new_parents: target
                .ancestors()
                .skip(1)
                .take_while(|p| !lexists(p))
                .map(Path::to_owned)
                .collect(),
        };
        let mut cross_drive = false;
        let result = (|| -> Result<()> {
            let index = locations.index();
            self.snapshot_index(&index)?;
            self.snapshot_sessions(sessions)?;
            let refs = self.snapshot_apps(plan, worktrees, locations)?;
            progress.advance(5);
            let apps = restart::diagnostics(
                plan,
                sessions,
                &folder.entries,
                &restart::process_list()?,
                from_deck,
                false,
            );
            ensure!(
                apps.blockers.is_empty(),
                "close running apps: {}",
                apps.blockers
                    .iter()
                    .filter_map(|app| app["app"].as_str())
                    .collect::<Vec<_>>()
                    .join(", ")
            );
            filesystem::require_unchanged_tree(&source, &folder.entries)?;
            let source_inode = signature(&source)?.inode;
            self.manifest.folder = FolderState::Pending("pending".into());
            if let Some(layout) = layout {
                self.publish_layout(layout, &plan.group_folders, folder, &mut changes, progress)?;
            } else {
                self.step("Project", &target, Reverse::Folder)?;
                cross_drive = filesystem::publish_folder(
                    &source,
                    &target,
                    &folder.entries,
                    &folder.links,
                    progress,
                    |copied| {
                        changes.published = true;
                        changes.target_inode = copied
                            .as_ref()
                            .map_or(Some(source_inode), |(inode, _)| Some(*inode));
                        changes.copied = copied.map(|(_, tree)| tree);
                        Ok(())
                    },
                    |item| {
                        let path = target.join(item);
                        let link = &folder.links[item];
                        ensure!(
                            fs::read_link(&path)? == link.original,
                            "link changed before rewriting: {}",
                            path.display()
                        );
                        self.step(
                            "Project links",
                            &path,
                            Reverse::Link(
                                path.clone(),
                                link.original.clone(),
                                link.junction,
                                link.directory,
                            ),
                        )
                    },
                )?;
            }
            self.set_folder_state(FolderState::Done(true))?;
            progress.advance(90);
            self.step("Frugale", &index, Reverse::File(index.clone()))?;
            update_registry(locations, data, &source, &target)?;
            progress.advance(92);
            self.apply_session_edits(sessions, locations)?;
            self.apply_apps_with_layout(plan, locations, items, layout)?;
            items.retain(|item| item["status"] != "updated");
            progress.advance(94);
            self.repair_apps_worktrees(worktrees, &refs, &mut Vec::new())?;
            self.apply_session_moves(sessions)?;
            progress.advance(96);
            if let Some(saved) = &mut self.manifest.layout {
                saved.published = Some((signature(&target)?, tree(&target, None)?));
                self.write_manifest()?;
                for (original, parked, copied) in &changes.layout_parks {
                    if *copied {
                        let entries = if original == &source {
                            &folder.entries
                        } else {
                            layout.unwrap().destination.as_ref().unwrap()
                        };
                        if let Some(warning) = cleanup_source(parked, &target, entries) {
                            plan.skipped.push(warning);
                        }
                    }
                }
            }
            if cross_drive {
                self.set_active("Project", &source);
                filesystem::require_unchanged_tree(&source, &folder.entries)?;
                let parked = source.with_file_name(format!(
                    ".frugale-moved-{}",
                    self.path.file_name().unwrap().to_string_lossy()
                ));
                self.step("Project", &source, Reverse::Parked)?;
                rename(&source, &parked)?;
                changes.parked = Some(parked.clone());
                self.manifest.extra.insert("parked".into(), json!(parked));
                self.write_manifest()?;
                filesystem::require_unchanged_tree(&parked, &folder.entries)?;
                filesystem::remove_tree(&parked)?;
            }
            progress.advance(98);
            Ok(())
        })();
        let copied_bytes = self.copied_bytes().unwrap_or_else(|error| {
            plan.skipped
                .push(one_line(format!("could not measure backup size: {error}")));
            0
        });
        match result {
            Ok(()) => {
                for entry in &self.manifest.journal {
                    move_item(
                        items,
                        &entry.app,
                        entry.item.display(),
                        "updated",
                        Value::Null,
                    );
                }
                (true, false, cross_drive, copied_bytes)
            }
            Err(error) => {
                items.retain(|item| item["status"] != "updated");
                let (app, item) = self
                    .active
                    .as_ref()
                    .map_or(("Project", source.as_path()), |entry| {
                        (entry.app.as_str(), entry.item.as_path())
                    });
                move_item(
                    items,
                    app,
                    item.display(),
                    "failed",
                    json!({"error": one_line(error)}),
                );
                progress.clear_files();
                progress.copy_percent = [progress.status.percent; 3];
                let rolled_back =
                    self.rollback_move(folder, &mut changes, &mut plan.skipped, items, progress);
                progress.clear_files();
                (false, rolled_back, cross_drive, copied_bytes)
            }
        }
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
    if let Some(value) = entry.safe.as_ref().filter(|_| lexists(file)) {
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

fn layout_park(path: &Path, label: &str, backup: &Path) -> PathBuf {
    path.with_file_name(format!(
        ".frugale-{label}-{}",
        backup.file_name().unwrap().to_string_lossy()
    ))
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

#[cfg(test)]
pub(crate) fn undo(
    locations: &Locations,
    time: &str,
    cwd: &Path,
    hooks: &mut impl UndoHooks,
) -> Result<UndoReport> {
    undo_with_progress(
        locations,
        time,
        cwd,
        hooks,
        &mut Progress::new(1, &mut |_| {}),
    )
}

fn undo_with_progress(
    locations: &Locations,
    time: &str,
    cwd: &Path,
    hooks: &mut impl UndoHooks,
    progress: &mut Progress<'_>,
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
    let mut backup = Backup {
        path,
        manifest,
        active: None,
        rollback: Vec::new(),
    };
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
        !(lexists(&source)
            && lexists(&target)
            && backup.manifest.folder.finished()
            && !backup
                .manifest
                .layout
                .as_ref()
                .is_some_and(|layout| layout.restored)),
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
    backup.check_layout_undo()?;
    let owners: Vec<_> = backup
        .manifest
        .owners
        .iter()
        .filter(|owner| backup.manifest.layout.is_none() || owner.as_str() != "Frugale Deck")
        .cloned()
        .collect();
    let mut blockers = hooks.check_apps(&owners)?;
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
        if backup.manifest.layout.is_some() && relative(name, &source).is_some() {
            continue;
        }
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
        if let Some(layout) = backup
            .manifest
            .layout
            .as_ref()
            .filter(|_| file == locations.deck().join("deck.db"))
        {
            let saved = backup.path.join(
                entry
                    .backup
                    .as_ref()
                    .ok_or_else(|| anyhow!("missing Deck backup"))?,
            );
            super::sql::undo_deck(
                &file,
                &saved,
                &source,
                &target,
                &locations.home,
                &layout.groups,
            )?;
        } else {
            restore_saved(&backup.path, entry, &file, &mut groups)?;
        }
    }
    progress.update(5);
    let mut links = Default::default();
    let mut cross_drive = false;
    let mut warning = None;
    let mut leftover = None;
    if backup.manifest.layout.is_some() {
        if folder {
            leftover = backup.restore_layout(progress)?;
            warning = log_move(locations, &target, &source);
        }
        hooks.repair_worktrees(&repo, &worktrees)?;
    } else if folder {
        let entries = tree(&target, None)?;
        links = link_targets(&target, &source, &entries, &mut blockers);
        if let Some(message) = blockers.first() {
            bail!("{message}");
        }
        cross_drive = filesystem::publish_folder(
            &target,
            &source,
            &entries,
            &links,
            progress,
            |_| Ok(()),
            |_| Ok(()),
        )?;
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
    progress.update(95);
    let update_index = backup.manifest.folder.finished() || folder;
    if update_index {
        restore_index(
            locations,
            &source,
            &target,
            &backup.manifest.index,
            backup.manifest.root.as_ref(),
        )?;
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

impl Backup {
    fn check_layout_undo(&self) -> Result<()> {
        let Some(saved) = self
            .manifest
            .layout
            .as_ref()
            .filter(|saved| !saved.restored)
        else {
            return Ok(());
        };
        let target = &self.manifest.to;
        let (root, entries) = saved
            .published
            .as_ref()
            .ok_or_else(|| anyhow!("folder publication did not finish"))?;
        ensure!(
            !lexists(&self.manifest.from),
            "original directory still exists: {}",
            self.manifest.from.display()
        );
        ensure!(
            plain(target, target, true)?
                && signature(target)? == *root
                && tree(target, None)? == *entries,
            "destination changed after the move: {}",
            target.display()
        );
        for name in if saved.destination {
            &["source", "destination"][..]
        } else {
            &["source"][..]
        } {
            let snapshot = self.path.join(name);
            let (root, entries) = saved
                .snapshots
                .get(*name)
                .ok_or_else(|| anyhow!("missing folder snapshot: {name}"))?;
            ensure!(
                plain(&snapshot, &self.path, true)?
                    && signature(&snapshot)? == *root
                    && tree(&snapshot, None)? == *entries,
                "folder snapshot changed: {name}"
            );
        }
        Ok(())
    }

    fn restore_layout(&mut self, progress: &mut Progress<'_>) -> Result<Option<String>> {
        self.check_layout_undo()?;
        let (source, target) = (self.manifest.from.clone(), self.manifest.to.clone());
        let mut paths = vec![("source", &source)];
        if self.manifest.layout.as_ref().unwrap().destination {
            paths.push(("destination", &target));
        }
        let mut staged = Vec::new();
        let count = paths.len();
        for (index, (name, original)) in paths.into_iter().enumerate() {
            progress.copy_band(index, count);
            let snapshot = self.path.join(name);
            let parent = original.parent().unwrap();
            let temp = if filesystem::different_volume(&snapshot, parent)? {
                let temp = Scratch::new(parent, ".frugale-undo-")?;
                filesystem::snapshot_tree(
                    &snapshot,
                    &temp.0.join("project"),
                    &tree(&snapshot, None)?,
                    progress,
                )?;
                Some(temp)
            } else {
                None
            };
            let restore = temp
                .as_ref()
                .map_or(snapshot, |temp| temp.0.join("project"));
            staged.push((restore, original, temp));
        }
        self.check_layout_undo()?;
        let parked = layout_park(&target, "before-undo", &self.path);
        rename(&target, &parked)?;
        let mut restored = Vec::new();
        let install = (|| -> Result<()> {
            for (restore, original, _) in &staged {
                rename(restore, original)?;
                restored.push((original, restore));
            }
            self.manifest.layout.as_mut().unwrap().restored = true;
            self.write_manifest()
        })();
        if let Err(error) = install {
            let mut failures = vec![one_line(error)];
            for (original, restore) in restored.into_iter().rev() {
                if let Err(error) = rename(original, restore) {
                    failures.push(format!(
                        "could not roll back {}: {error}",
                        original.display()
                    ));
                }
            }
            if let Err(error) = rename(&parked, &target) {
                failures.push(format!("project kept at {}: {error}", parked.display()));
            }
            bail!("{}", failures.join("\n"));
        }
        let (root, entries) = self
            .manifest
            .layout
            .as_ref()
            .unwrap()
            .published
            .as_ref()
            .unwrap();
        if signature(&parked).is_ok_and(|info| info.inode == root.inode) {
            Ok(cleanup_source(&parked, &source, entries))
        } else {
            Ok(Some(format!(
                "project kept at {}: folder changed during undo",
                parked.display()
            )))
        }
    }
}

pub(super) fn reverse_backup(
    locations: &Locations,
    from: &Path,
    to: &Path,
) -> Result<Option<String>> {
    if !lexists(&locations.plugin().join("move-backups")) {
        return Ok(None);
    }
    let backups = backup_root(locations)?;
    let from = resolve(from)?;
    let mut paths = fs::read_dir(&backups)?.collect::<io::Result<Vec<_>>>()?;
    paths.sort_unstable_by_key(|entry| std::cmp::Reverse(entry.file_name()));
    for entry in paths {
        let name = entry.file_name();
        let Some(time) = name.to_str().filter(|time| valid_timestamp(time)) else {
            continue;
        };
        let file = entry.path().join("manifest.json");
        if !plain(&file, &backups, false)? {
            continue;
        }
        let Ok(manifest) = serde_json::from_slice::<Manifest>(&fs::read(file)?) else {
            continue;
        };
        if manifest.undone || !manifest.folder.finished() {
            continue;
        }
        if path_key(&manifest.to) == path_key(&from) && path_key(&manifest.from) == path_key(to) {
            return Ok(manifest
                .layout
                .and_then(|layout| layout.published.map(|_| time.to_owned())));
        }
        if [manifest.from, manifest.to]
            .iter()
            .any(|path| path_key(path) == path_key(&from))
        {
            break;
        }
    }
    Ok(None)
}

pub(super) fn reverse(
    request: MoveRequest<'_>,
    from: &Path,
    to: &Path,
    time: &str,
    dry_run: bool,
    mut progress: impl FnMut(super::MoveProgress),
    job: &Arc<Job>,
) -> Result<Value> {
    let locations = request.locations;
    let path = backup_root(locations)?.join(time);
    let mut plan = AppPlan::new(from, to, &locations.home);
    let mut items = Vec::new();
    let mut progress = Progress::new(1, &mut progress);
    let processes = restart::process_list()?;
    if dry_run {
        plan.job = job.clone();
        plan.lean = true;
        let sessions =
            super::sessions::plan_sessions_with(from, to, locations, job, false)?;
        plan.include_sessions(&sessions);
        plan.inspect(locations, &processes)?;
        let found = job.source_tree(from)?;
        // An unreadable entry stops an undo, with the walk's own error.
        if !found.1.is_empty() {
            tree(from, None)?;
        }
        let diagnostics =
            restart::diagnostics(&mut plan, &sessions, &found.0, &processes, true, true);
        let file = path.join("manifest.json");
        ensure!(plain(&file, &path, false)?, "move backup not found");
        let backup = Backup {
            manifest: serde_json::from_slice(&fs::read(file)?)?,
            path,
            active: None,
            rollback: Vec::new(),
        };
        let mut report = super::MoveReport {
            blockers: diagnostics.blockers,
            ..Default::default()
        };
        if let Err(error) = backup.check_layout_undo() {
            report
                .blockers
                .push(restart::message_blocker(&one_line(error)));
        }
        let mut result = report.json(&mut plan, &sessions, &backup.path);
        result["source_files"] = json!(super::source_files(&found.0));
        result["open_chats"] = json!(diagnostics.open_chats);
        result["busy_chats"] = json!(diagnostics.busy);
        progress.advance(100);
        return Ok(result);
    }
    let Some(closed) = restart::close_for_move(request.close_apps, &processes, from, &mut items)
    else {
        return Ok(super::move_result(
            json!({"from": from, "to": to, "backup": path}),
            false,
            false,
            items,
        ));
    };
    let mut hooks = restart::NativeUndoHooks {
        home: &locations.home,
    };
    let result = undo_with_progress(locations, time, request.cwd, &mut hooks, &mut progress);
    let (report, ok) = match result {
        Ok(report) => {
            restart::finish_closed(&closed, &mut items, &plan, request.reopen);
            (serde_json::to_value(report)?, true)
        }
        Err(error) => {
            restart::reopen_apps(&closed, &mut items, None, Some(from));
            move_item(
                &mut items,
                "Project",
                from.display(),
                "failed",
                json!({"error": one_line(error)}),
            );
            (json!({"from": from, "to": to, "backup": path}), false)
        }
    };
    progress.advance(if ok { 100 } else { progress.status.percent });
    Ok(super::move_result(report, ok, false, items))
}
