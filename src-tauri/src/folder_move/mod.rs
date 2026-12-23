//! Native project-folder move primitives shared by validation, planning and undo.

pub(crate) mod apps;
pub(crate) mod backup;
mod config;
pub(crate) mod filesystem;
pub(crate) mod git;
mod job;
mod logs;
pub(crate) mod registry;
pub(crate) mod restart;
mod scan;
pub(crate) mod sessions;
mod sql;
pub(crate) mod view;
mod xml;

#[cfg(test)]
mod tests;

use anyhow::{bail, Result};
use apps::{category, move_item, AppPlan};
use filesystem::{recreated_links, FolderPlan, RecreatedLink};
pub(crate) use job::Job;
use job::Stage;
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use sessions::SessionPlan;
use std::collections::BTreeMap;
use std::fs;
use std::io;
use std::path::{Component, Path, PathBuf};
use std::sync::Arc;
use std::time::{Duration, Instant};

pub(crate) struct Locations {
    pub home: PathBuf,
    pub appdata: Option<PathBuf>,
    pub local_appdata: Option<PathBuf>,
}

impl Locations {
    fn plugin(&self) -> PathBuf {
        data_path(&self.home, &crate::compat::DATA_DIRS)
    }

    fn deck(&self) -> PathBuf {
        data_path(&self.home, &crate::compat::DECK_DIRS)
    }

    fn index(&self) -> PathBuf {
        self.plugin().join("projects.json")
    }

    fn app_config_roots(&self) -> Result<[PathBuf; 2]> {
        let root = |value: &Option<PathBuf>, fallback: &str| {
            let default = crate::compat::under(&self.home, fallback);
            absolute(
                value
                    .as_deref()
                    .filter(|p| !p.as_os_str().is_empty())
                    .unwrap_or(&default),
                &self.home,
            )
        };
        Ok([
            root(&self.appdata, "AppData/Roaming")?,
            root(&self.local_appdata, "AppData/Local")?,
        ])
    }

    fn default_root(&self) -> PathBuf {
        // An existing projects folder from before the move into ~/.frugale/deck stays the default.
        let old = ["Frugale Deck/Projects", "Frugal Deck/Projects"]
            .iter()
            .map(|name| crate::compat::under(&self.home, name))
            .find(|path| path.is_dir());
        if let Some(old) = old {
            return old;
        }
        let deck = crate::compat::under(&self.home, ".frugale/deck");
        let base = if deck.is_dir() {
            deck
        } else {
            data_path(&self.home, &["Frugale", "Frugal"])
        };
        base.join("Projects")
    }
}

fn data_path(home: &Path, names: &[&str]) -> PathBuf {
    names
        .iter()
        .map(|name| crate::compat::under(home, name))
        .find(|path| path.exists())
        .unwrap_or_else(|| crate::compat::under(home, names[0]))
}

pub(crate) fn path_key(path: &Path) -> String {
    let path = path
        .components()
        .collect::<PathBuf>()
        .to_string_lossy()
        .into_owned();
    if cfg!(windows) {
        path.replace('/', "\\").to_lowercase()
    } else {
        path
    }
}

// pathlib compares Windows paths case-insensitively and regards the base itself as relative.
pub(crate) fn relative<'a>(path: &'a Path, base: &Path) -> Option<&'a Path> {
    let mut parts = path.components();
    for expected in base.components() {
        let actual = parts.next()?;
        if actual != expected
            && (!cfg!(windows)
                || actual.as_os_str().to_string_lossy().to_lowercase()
                    != expected.as_os_str().to_string_lossy().to_lowercase())
        {
            return None;
        }
    }
    Some(parts.as_path())
}

fn relocated(path: &Path, source: &Path, target: &Path) -> PathBuf {
    relative(path, source).map_or_else(
        || path.to_owned(),
        |rest| {
            if rest.as_os_str().is_empty() {
                target.to_owned()
            } else {
                target.join(rest)
            }
        },
    )
}

fn has_parent(path: &Path) -> bool {
    path.components().any(|part| part == Component::ParentDir)
}

fn absolute(path: &Path, home: &Path) -> io::Result<PathBuf> {
    let text = path.to_string_lossy();
    let bytes = text.as_bytes();
    if cfg!(windows)
        && bytes.first() == Some(&b'/')
        && bytes.get(1).is_some_and(u8::is_ascii_alphabetic)
        && (bytes.len() == 2 || bytes.get(2) == Some(&b'/'))
    {
        return filesystem::absolute(Path::new(&format!(
            "{}:/{}",
            &text[1..2],
            text.get(3..).unwrap_or("")
        )));
    }
    let tail = text
        .strip_prefix("~/")
        .or_else(|| cfg!(windows).then(|| text.strip_prefix("~\\")).flatten());
    if let Some(tail) = tail {
        filesystem::absolute(&home.join(tail))
    } else if text == "~" {
        filesystem::absolute(home)
    } else {
        filesystem::absolute(path)
    }
}

fn resolve(path: &Path) -> io::Result<PathBuf> {
    filesystem::resolve(path)
}

fn plain(path: &Path, base: &Path, directory: bool) -> io::Result<bool> {
    let Some(rest) = relative(path, base).filter(|p| !has_parent(p)) else {
        return Ok(false);
    };
    let result = (|| {
        let mut current = base.to_owned();
        let mut info = fs::symlink_metadata(base)?;
        if !info.is_dir() || filesystem::linked(&info) {
            return Ok(false);
        }
        for part in rest.components() {
            current.push(part);
            info = fs::symlink_metadata(&current)?;
            if filesystem::linked(&info) {
                return Ok(false);
            }
        }
        Ok(if directory {
            info.is_dir()
        } else {
            info.is_file()
        })
    })();
    match result {
        Err(error) if missing(&error) => Ok(false),
        other => other,
    }
}

fn missing(error: &io::Error) -> bool {
    matches!(
        error.kind(),
        io::ErrorKind::NotFound | io::ErrorKind::NotADirectory
    )
}

fn lexists(path: &Path) -> bool {
    fs::symlink_metadata(path).is_ok()
}

fn one_line(error: impl std::fmt::Display) -> String {
    error.to_string().lines().collect::<Vec<_>>().join(" ")
}

#[cfg(windows)]
fn windows_error(error: &io::Error) -> String {
    let message = error.to_string();
    error.raw_os_error().map_or_else(
        || message.clone(),
        |code| {
            let suffix = format!(" (os error {code})");
            format!(
                "[WinError {code}] {}",
                message.strip_suffix(&suffix).unwrap_or(&message)
            )
        },
    )
}

/// Why a folder's files must stay where they are. The dialog then offers to only use another folder.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "lowercase")]
pub(crate) enum Protection {
    Data,
    Home,
    System,
}

impl Protection {
    fn reason(self) -> &'static str {
        match self {
            Self::Data => "this folder holds Frugale's or Claude's own data",
            Self::Home => "this is your user folder or a folder that contains it",
            Self::System => "this is a system or tool folder",
        }
    }
}

#[derive(Debug)]
pub(crate) struct Protected(pub Protection, String);

impl std::fmt::Display for Protected {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.1)
    }
}

impl std::error::Error for Protected {}

fn protection(path: &Path, home: &Path, allow_temp: bool) -> Option<Protection> {
    if relative(home, path).is_some() {
        Some(Protection::Home)
    } else {
        excluded_as(path, home, allow_temp)
    }
}

/// Why a workspace can't just use `target`, which is never created, read or moved here.
pub(crate) fn unusable(target: &Path, home: &Path) -> Option<String> {
    let target = match absolute(target, home).and_then(|path| resolve(&path)) {
        Ok(path) => path,
        Err(error) => return Some(format!("cannot use {}: {error}", target.display())),
    };
    if let Some(found) = target.ancestors().find(|path| lexists(path)) {
        if !found.is_dir() {
            return Some(format!("this is a file, not a folder: {}", found.display()));
        }
    }
    protection(&target, home, true).map(|kind| format!("{}: {}", kind.reason(), target.display()))
}

fn excluded(path: &Path, home: &Path, allow_temp: bool) -> bool {
    excluded_as(path, home, allow_temp).is_some()
}

fn excluded_as(path: &Path, home: &Path, allow_temp: bool) -> Option<Protection> {
    let parts = relative(path, home);
    let mut names = parts
        .unwrap_or(path)
        .components()
        .map(|c| c.as_os_str().to_string_lossy().to_lowercase());
    // The user's own folders sit inside the Deck's data folder.
    let mut head = names.clone();
    let user = head.next().as_deref() == Some(".frugale")
        && matches!(
            (head.next().as_deref(), head.next().as_deref()),
            (Some("deck"), Some("projects" | "sessions")) | (Some("plugin"), Some("sessions"))
        );
    if parts.is_some()
        && !user
        && names
            .clone()
            .next()
            .is_some_and(|n| n.starts_with(".claude") || n.starts_with(".frugal"))
    {
        return Some(Protection::Data);
    }
    if parts.is_none() {
        names.next();
        // Windows splits the drive/UNC prefix and its root into two components.
        if cfg!(windows) {
            names.next();
        }
    }
    let system = names.any(|name| {
        name.starts_with("program files")
            || (!allow_temp && matches!(name.as_str(), "temp" | "tmp"))
            || matches!(
                name.as_str(),
                ".git"
                    | "node_modules"
                    | "venv"
                    | ".venv"
                    | "virtualenv"
                    | ".virtualenv"
                    | "appdata"
                    | "$recycle.bin"
                    | "system volume information"
                    | "windows"
                    | ".scratchpad"
                    | "scratchpad"
                    | "scratchpads"
            )
    });
    system.then_some(Protection::System)
}

pub(crate) fn move_paths(
    path: &Path,
    to: Option<&Path>,
    projects_root: &Path,
    home: &Path,
) -> Result<(PathBuf, PathBuf)> {
    let source = absolute(path, home)?;
    let root = resolve(projects_root)?;
    let target = match to {
        Some(path) => absolute(path, home)?,
        None => source
            .file_name()
            .map_or(root.clone(), |name| root.join(name)),
    };
    let target = match (target.parent(), target.file_name()) {
        (Some(parent), Some(name)) => resolve(parent)?.join(name),
        _ => resolve(&target)?,
    };
    Ok((source, target))
}

pub(crate) fn validate_paths(
    path: &Path,
    to: Option<&Path>,
    projects_root: &Path,
    locations: &Locations,
    from_deck: bool,
    dry_run: bool,
) -> Result<(PathBuf, PathBuf)> {
    validate_move_paths(
        path,
        to,
        projects_root,
        locations,
        from_deck,
        dry_run,
        false,
    )
}

fn validate_move_paths(
    path: &Path,
    to: Option<&Path>,
    projects_root: &Path,
    locations: &Locations,
    from_deck: bool,
    dry_run: bool,
    allow_existing: bool,
) -> Result<(PathBuf, PathBuf)> {
    let (mut source, target) = move_paths(path, to, projects_root, &locations.home)?;
    let info = match fs::symlink_metadata(&source) {
        Err(error) if missing(&error) => bail!("source is missing: {}", source.display()),
        other => other?,
    };
    let link = filesystem::linked(&info);
    if !link {
        source = resolve(&source)?;
    }
    if !from_deck && relative(&source, &resolve(projects_root)?).is_some() && !dry_run {
        bail!(
            "source is already inside the projects root: {}",
            source.display()
        );
    }
    if !allow_existing && lexists(&target) {
        bail!("target already exists: {}", target.display());
    }
    // Before the other target checks: a folder that can't move may still be replaced by one inside it.
    if !link {
        if !source.is_dir() {
            bail!("this is a file, not a folder: {}", source.display());
        }
        // A drive is never moved whole, and the main folder can be set to one.
        let drive = source.parent().is_none().then_some(Protection::System);
        if let Some(kind) = protection(&source, &locations.home, false).or(drive) {
            let inside = relative(&source, &locations.home);
            let temporary = inside
                .unwrap_or(&source)
                .components()
                .skip(if inside.is_some() { 0 } else { 1 })
                .any(|p| {
                    matches!(
                        p.as_os_str().to_string_lossy().to_lowercase().as_str(),
                        "appdata" | "temp" | "tmp"
                    )
                })
                || (inside.is_none()
                    && relative(&source, &resolve(&std::env::temp_dir())?).is_some());
            let message = if kind == Protection::System && temporary {
                "Folders inside AppData or Temp can't be moved".to_owned()
            } else {
                format!("{}: {}", kind.reason(), source.display())
            };
            bail!(Protected(kind, message));
        }
    }
    if relative(&target, &source).is_some() {
        bail!("target is inside the source: {}", target.display());
    }
    if link {
        bail!("source is a junction or symlink: {}", source.display());
    }
    Ok((source, target))
}

pub(crate) fn prepare_folder(
    source: &Path,
    target: &Path,
    cwd: &Path,
    dry_run: bool,
) -> Result<filesystem::FolderPlan> {
    let mut folder = inspect_folder(source, target, cwd, dry_run, &Job::new())?;
    if dry_run {
        if let Err(error) = filesystem::check_windows_locks(source, &folder.entries) {
            folder.blockers.push(one_line(error));
        }
        inspect_volume(source, target, &mut folder);
    } else {
        if let Some(message) = folder.blockers.first() {
            bail!("{message}");
        }
        filesystem::check_windows_locks(source, &folder.entries)?;
    }
    Ok(folder)
}

fn inspect_folder(
    source: &Path,
    target: &Path,
    cwd: &Path,
    dry_run: bool,
    job: &Job,
) -> Result<FolderPlan> {
    let mut blockers = Vec::new();
    if relative(&resolve(cwd)?, source).is_some() {
        blockers.push(format!(
            "current directory is inside the source: {}",
            source.display()
        ));
    }
    let entries = if dry_run {
        let found = job.source_tree(source)?;
        blockers.extend(found.1.iter().cloned());
        found.0.clone()
    } else {
        filesystem::tree(source, None)?
    };
    let links = filesystem::link_targets(source, target, &entries, &mut blockers);
    Ok(FolderPlan {
        entries,
        links,
        blockers,
        cross_drive: false,
    })
}

fn inspect_volume(source: &Path, target: &Path, folder: &mut FolderPlan) {
    if let Some(parent) = target.ancestors().skip(1).find(|p| p.exists()) {
        match filesystem::different_volume(source, parent) {
            Ok(different) => folder.cross_drive = different,
            Err(error) => folder.blockers.push(one_line(format!(
                "cannot inspect destination filesystem: {error}"
            ))),
        }
    }
}

#[derive(Clone, Copy, Default, Deserialize, Serialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub(crate) enum ConflictMode {
    #[default]
    Refuse,
    Merge,
    Replace,
    Separate,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct GroupFolders {
    pub workspace: String,
    pub groups: Vec<String>,
    #[serde(default)]
    pub move_files: bool,
}

#[derive(Clone, Copy)]
pub(crate) struct MoveRequest<'a> {
    pub locations: &'a Locations,
    pub path: &'a Path,
    pub to: Option<&'a Path>,
    pub cwd: &'a Path,
    pub from_deck: bool,
    pub close_apps: &'a [u32],
    pub reopen: bool,
    pub conflict: ConflictMode,
    pub group_folders: Option<&'a GroupFolders>,
}

#[derive(Clone, Copy, Serialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct MoveProgress {
    pub done: usize,
    pub total: usize,
    pub percent: u8,
    pub files: Option<FileProgress>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub(crate) enum FileStage {
    Copy,
    Check,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct FileProgress {
    pub stage: FileStage,
    pub done: usize,
    pub total: usize,
}

struct Progress<'a> {
    emit: &'a mut dyn FnMut(MoveProgress),
    status: MoveProgress,
    sent: Instant,
    copy_percent: [u8; 3],
}

impl<'a> Progress<'a> {
    const INTERVAL: Duration = Duration::from_millis(100);

    fn new(total: usize, emit: &'a mut dyn FnMut(MoveProgress)) -> Self {
        let status = MoveProgress {
            done: 0,
            total,
            percent: 0,
            files: None,
        };
        emit(status);
        Self {
            emit,
            status,
            sent: Instant::now(),
            copy_percent: [5, 47, 90],
        }
    }

    /// Gives copy `index` of `count` its share of the bar. A rollback keeps its flat band.
    fn copy_band(&mut self, index: usize, count: usize) {
        if self.copy_percent[0] != self.copy_percent[2] {
            self.copy_percent = [0, 1, 2].map(|half| (5 + 85 * (2 * index + half) / (2 * count)) as u8);
        }
    }

    fn send(&mut self, percent: u8, files: Option<FileProgress>) {
        self.status.percent = self.status.percent.max(percent);
        self.status.files = files;
        (self.emit)(self.status);
        self.sent = Instant::now();
    }

    fn advance(&mut self, percent: u8) {
        self.status.done += 1;
        self.send(percent, None);
    }

    fn update(&mut self, percent: u8) {
        if self.status.files.is_some() || self.sent.elapsed() >= Self::INTERVAL {
            self.send(percent, None);
        }
    }

    fn clear_files(&mut self) {
        if self.status.files.is_some() {
            self.send(self.status.percent, None);
        }
    }

    fn files(&mut self, stage: FileStage, done: usize, total: usize) {
        let files = FileProgress { stage, done, total };
        if self.status.files == Some(files)
            || (self.status.files.is_some_and(|last| last.stage == stage)
                && done != total
                && self.sent.elapsed() < Self::INTERVAL)
        {
            return;
        }
        let [start, middle, end] = self.copy_percent;
        let (from, to) = match stage {
            FileStage::Copy => (start, middle),
            FileStage::Check => (middle, end),
        };
        let percent = if total == 0 {
            to
        } else {
            from + (((to - from) as u128 * done as u128) / total as u128) as u8
        };
        self.send(percent, Some(files));
    }
}

fn source_files(tree: &filesystem::Tree) -> usize {
    tree.values().filter(|info| info.is_regular_file()).count()
}

#[derive(Default)]
struct MoveReport {
    index: Option<(PathBuf, usize)>,
    copied_bytes: u64,
    blockers: Vec<Value>,
    links: Vec<RecreatedLink>,
    worktrees: Vec<PathBuf>,
    destination: Option<Value>,
    group_folders: BTreeMap<String, PathBuf>,
}

impl MoveReport {
    fn json(self, plan: &mut AppPlan, sessions: &SessionPlan, backup: &Path) -> Value {
        let mut changes = BTreeMap::new();
        for (path, (count, transcript)) in &sessions.changes {
            changes.insert(
                PathBuf::from(path_key(path)),
                (
                    path,
                    *count,
                    if *transcript {
                        "claude_transcripts"
                    } else {
                        "other"
                    },
                ),
            );
        }
        for edit in &plan.edits {
            changes.insert(
                PathBuf::from(path_key(&edit.path)),
                (&edit.path, edit.count, category(&edit.owner)),
            );
        }
        if let Some((index, count)) = &self.index {
            changes.insert(PathBuf::from(path_key(index)), (index, *count, "other"));
        }
        let mut summary = BTreeMap::from([
            ("claude_transcripts", 0),
            ("claude_config", 0),
            ("deck", 0),
            ("jetbrains", 0),
            ("vscode", 0),
            ("codex", 0),
            ("git", 0),
            ("other", 0),
        ]);
        let changed: Vec<_> = changes
            .into_values()
            .map(|(file, count, category)| {
                *summary.get_mut(category).unwrap() += 1;
                json!({"file": file, "count": count})
            })
            .collect();
        plan.report_skips();
        let mut value = json!({
            "from": plan.source, "to": plan.target, "changed": changed, "summary": summary,
            "backup_copied_bytes": self.copied_bytes, "skipped": plan.skipped, "manual": plan.manual,
            "backup": backup, "blockers": self.blockers, "recreated_links": self.links,
            "repaired_worktrees": self.worktrees, "updates": plan.updates,
        });
        if let Some(destination) = self.destination {
            value["destination"] = destination;
        }
        if !self.group_folders.is_empty() {
            value["group_folders"] = json!(self.group_folders);
        }
        value
    }
}

fn move_result(mut report: Value, ok: bool, rolled_back: bool, items: Vec<Value>) -> Value {
    report["ok"] = json!(ok);
    report["rolled_back"] = json!(rolled_back);
    report["items"] = json!(items);
    report
}

/// Moves, or with `dry_run` plans, scanning everything from scratch.
pub(crate) fn run(
    request: MoveRequest<'_>,
    dry_run: bool,
    progress: impl FnMut(MoveProgress),
) -> Result<Value> {
    run_in(request, dry_run, progress, Arc::new(Job::new()))
}

/// A dry run for the dialog: cancellable through `job`, reporting to it and reusing what it read.
pub(crate) fn check(request: MoveRequest<'_>, job: &Arc<Job>) -> Result<Value> {
    run_in(request, true, |_| {}, job.clone())
}

/// What the move would find at the destination, without reading the source, its chats or the apps.
pub(crate) fn destination(request: MoveRequest<'_>) -> Result<Option<Value>> {
    let locations = request.locations;
    let data = registry::read_state(locations)?;
    let (from, to) = move_paths(request.path, request.to, &data.root, &locations.home)?;
    if request.conflict == ConflictMode::Refuse
        && request.group_folders.is_none()
        && backup::reverse_backup(locations, &from, &to)?.is_some()
    {
        return Ok(None);
    }
    let (source, target) = validate_move_paths(
        request.path,
        request.to,
        &data.root,
        locations,
        request.from_deck,
        true,
        true,
    )?;
    filesystem::Destination::inspect(&source, &target, locations)?
        .map(|info| info.report(&source, &target))
        .transpose()
}

fn run_in(
    request: MoveRequest<'_>,
    dry_run: bool,
    mut progress: impl FnMut(MoveProgress),
    job: Arc<Job>,
) -> Result<Value> {
    let locations = request.locations;
    let mut data = registry::read_state(locations)?;
    let (from, to) = move_paths(request.path, request.to, &data.root, &locations.home)?;
    if request.conflict == ConflictMode::Refuse && request.group_folders.is_none() {
        if let Some(time) = backup::reverse_backup(locations, &from, &to)? {
            return backup::reverse(request, &from, &to, &time, dry_run, progress, &job);
        }
    }
    let (source, requested_target) = validate_move_paths(
        request.path,
        request.to,
        &data.root,
        locations,
        request.from_deck,
        dry_run,
        dry_run || request.conflict != ConflictMode::Refuse,
    )?;
    let destination = filesystem::Destination::inspect(&source, &requested_target, locations)?;
    if destination.is_some() && request.conflict == ConflictMode::Refuse && !dry_run {
        bail!("target already exists: {}", requested_target.display());
    }
    let target = destination
        .as_ref()
        .filter(|_| request.conflict == ConflictMode::Separate)
        .map_or_else(|| requested_target.clone(), |info| info.separate.clone());
    let existing = destination.as_ref().filter(|_| {
        matches!(
            request.conflict,
            ConflictMode::Merge | ConflictMode::Replace
        )
    });
    let time = registry::timestamp()?;
    let mut backup_path = locations.plugin().join("move-backups").join(&time);
    let mut progress = Progress::new(if dry_run { 1 } else { 8 }, &mut progress);
    let mut plan = AppPlan::new(&source, &target, &locations.home);
    plan.job = job.clone();
    plan.lean = dry_run;
    let mut sessions = SessionPlan::default();
    let mut report = MoveReport::default();
    if let Some(info) = &destination {
        report.destination = Some(info.report(&source, &requested_target)?);
        if request.conflict == ConflictMode::Refuse {
            return Ok(json!({
                "error": format!("target already exists: {}", requested_target.display()),
                "blockers": [], "from": source, "to": target, "destination": report.destination,
            }));
        }
    }
    let mut items = Vec::new();
    let mut closed = Vec::new();

    let mut processes = restart::process_list()
        .map_err(|error| {
            plan.skipped
                .push(one_line(format!("could not list processes: {error}")));
        })
        .ok();
    let empty = BTreeMap::new();
    if !dry_run && !request.close_apps.is_empty() {
        let Some(apps) = restart::close_for_move(
            request.close_apps,
            processes.as_ref().unwrap_or(&empty),
            &source,
            &mut items,
        ) else {
            return Ok(move_result(
                report.json(&mut plan, &sessions, &backup_path),
                false,
                false,
                items,
            ));
        };
        closed = apps;
    }

    let result = (|| -> Result<Value> {
        let _lock = if dry_run {
            None
        } else {
            backup_path = registry::backup_root(locations)?.join(&time);
            let lock = registry::lock_state(locations, Duration::from_secs(5))?;
            data = registry::read_state(locations)?;
            if !request.close_apps.is_empty() {
                processes = Some(restart::process_list()?);
            }
            Some(lock)
        };

        // A check reads the source tree, the transcripts and the app data at the same time.
        let mut early = None;
        if dry_run {
            let processes = processes.as_ref().unwrap_or(&empty);
            std::thread::scope(|scope| {
                scope.spawn(|| {
                    // A failure here shows again below, where it is reported.
                    let _ = job.source_tree(&source);
                });
                scope.spawn(|| {
                    let mut apps = AppPlan::new(&source, &target, &locations.home);
                    apps.job = job.clone();
                    apps.lean = true;
                    apps.prefetch(locations, processes);
                });
                early = Some(job.timed("transcripts", || {
                    sessions::plan_sessions_with(&source, &target, locations, &job, false)
                }));
            });
            job.check()?;
        }

        let mut folder = inspect_folder(&source, &target, request.cwd, dry_run, &job)?;
        let groups = registry::plan_groups(locations, request.group_folders, &target)?;
        report.group_folders = groups
            .iter()
            .map(|group| (group.name.clone(), group.target.clone()))
            .collect();
        plan.group_folders = report.group_folders.clone();
        let layout = if existing.is_some() || !groups.is_empty() {
            if existing.is_some() && relative(&resolve(request.cwd)?, &target).is_some() {
                bail!(
                    "current directory is inside the destination: {}",
                    target.display()
                );
            }
            Some(filesystem::Layout::plan(
                &source,
                &target,
                &folder.entries,
                existing,
                request.conflict,
                &groups,
            )?)
        } else {
            None
        };
        let worktrees = git::Worktrees::discover(&source, &locations.home, &mut folder.blockers)
            .unwrap_or_else(|error| {
                folder.blockers.push(one_line(error));
                git::Worktrees {
                    repo: source.clone(),
                    paths: Vec::new(),
                }
            });
        let planning = (|| -> Result<()> {
            if let Some(layout) = &layout {
                layout.check_worktrees(&worktrees, &source, &target)?;
            }
            sessions = match early.take() {
                Some(found) => found?,
                None => sessions::plan_sessions_with(&source, &target, locations, &job, true)?,
            };
            plan.include_sessions(&sessions);
            job.timed("apps", || {
                plan.inspect(locations, processes.as_ref().unwrap_or(&empty))
            })
        })();
        if let Err(error) = planning {
            if !dry_run {
                return Err(error);
            }
            folder.blockers.push(one_line(error));
        }
        job.check()?;
        job.step(Stage::Changes, 0.0, 0, 1);
        report.index = Some((
            locations.index(),
            registry::indexed_rows(&data, &source, &target).len().max(1),
        ));
        if processes.is_none() {
            folder.blockers.push("could not list processes".into());
        }
        let diagnostics = job.timed("processes and locks", || {
            restart::diagnostics(
                &mut plan,
                &sessions,
                &folder.entries,
                processes.as_ref().unwrap_or(&empty),
                request.from_deck,
                dry_run,
            )
        });
        job.step(Stage::Changes, 1.0, 1, 1);
        if dry_run {
            inspect_volume(&source, &target, &mut folder);
            report.blockers = diagnostics.blockers;
            report.blockers.extend(
                folder
                    .blockers
                    .iter()
                    .map(|message| restart::message_blocker(message)),
            );
            report.links = recreated_links(&target, &folder.links, folder.cross_drive);
            report.worktrees = worktrees.relocated(&source, &target).paths;
            let mut value = std::mem::take(&mut report).json(&mut plan, &sessions, &backup_path);
            value["transcripts"] = json!(sessions
                .snapshots
                .iter()
                .filter(|path| sessions::is_transcript(path))
                .count());
            value["source_files"] = json!(source_files(&folder.entries));
            value["open_chats"] = json!(diagnostics.open_chats);
            value["busy_chats"] = json!(diagnostics.busy);
            progress.advance(100);
            return Ok(value);
        }
        if !folder.blockers.is_empty() {
            report.blockers = folder
                .blockers
                .iter()
                .map(|message| restart::message_blocker(message))
                .collect();
            bail!("{}", folder.blockers.join("\n"));
        }
        report.blockers = diagnostics.blockers;
        if !report.blockers.is_empty() {
            restart::record_running_apps(&report.blockers, &mut items);
            restart::reopen_apps(&closed, &mut items, None, Some(&source));
            return Ok(move_result(
                std::mem::take(&mut report).json(&mut plan, &sessions, &backup_path),
                false,
                false,
                std::mem::take(&mut items),
            ));
        }
        filesystem::check_windows_locks(&source, &folder.entries)?;
        progress.advance(3);

        let mut backup = backup::Backup::create_at(&source, &target, &data, backup_path.clone())?;
        let (ok, rolled_back, cross_drive, copied_bytes) = backup.execute(
            &mut plan,
            &sessions,
            &worktrees,
            &folder,
            layout.as_ref(),
            data,
            locations,
            request.from_deck,
            &mut items,
            &mut progress,
        );
        report.copied_bytes = copied_bytes;
        let rolled_back = if ok {
            if let Some(warning) = registry::log_move(locations, &source, &target) {
                plan.skipped.push(warning);
            }
            restart::finish_closed(&closed, &mut items, &plan, request.reopen);
            plan.finish_updates(&mut items);
            report.links = recreated_links(&target, &folder.links, cross_drive);
            report.worktrees = worktrees.relocated(&source, &target).paths;
            progress.advance(100);
            false
        } else {
            restart::reopen_apps(&closed, &mut items, None, Some(&source)) && rolled_back
        };
        Ok(move_result(
            std::mem::take(&mut report).json(&mut plan, &sessions, &backup_path),
            ok,
            rolled_back,
            std::mem::take(&mut items),
        ))
    })();

    match result {
        Ok(value) => Ok(value),
        Err(error) if dry_run => Err(error),
        Err(error) => {
            restart::reopen_apps(&closed, &mut items, None, Some(&source));
            if !request.from_deck {
                return Err(error);
            }
            move_item(
                &mut items,
                "Project",
                source.display(),
                "failed",
                json!({"error": one_line(error)}),
            );
            Ok(move_result(
                report.json(&mut plan, &sessions, &backup_path),
                false,
                false,
                items,
            ))
        }
    }
}
