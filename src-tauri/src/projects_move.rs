use crate::folder_move::{self, ConflictMode, GroupFolders, Locations, MoveProgress, MoveRequest};
use serde::{Deserialize, Serialize};
use std::collections::HashSet;
use serde_json::Value;
use std::path::{Component, Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::atomic::{AtomicU64, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use tauri::{AppHandle, Emitter, Manager};

fn invalid() -> String {
    crate::i18n::t("error.invalid-request", &[])
}

// Project folders are stored with `~` and forward slashes; the script gets a full path, never a flag.
pub(crate) fn absolute(path: &str, home: &Path) -> Option<PathBuf> {
    if path.is_empty() || path.chars().any(char::is_control) {
        return None;
    }
    let native = if cfg!(windows) { path.replace('/', "\\") } else { path.to_owned() };
    let path = if native == "~" {
        home.to_owned()
    } else if let Some(rest) = native.strip_prefix(if cfg!(windows) { "~\\" } else { "~/" }) {
        home.join(rest)
    } else {
        PathBuf::from(native)
    };
    path.is_absolute().then_some(path)
}

pub(crate) fn move_args(from: &Path, to: &Path, dry_run: bool, close_apps: &[u32], reopen: bool) -> Vec<String> {
    let mut args: Vec<String> = vec!["move".into(), from.to_string_lossy().into_owned(), "--to".into(), to.to_string_lossy().into_owned()];
    if dry_run {
        args.push("--dry-run".into());
    }
    args.extend(["--json".into(), "--from-deck".into()]);
    if !dry_run {
        if !close_apps.is_empty() {
            args.push("--close-apps".into());
            args.push(close_apps.iter().map(u32::to_string).collect::<Vec<_>>().join(","));
        }
        if reopen {
            args.push("--reopen".into());
        }
    }
    args
}

// A refusal ({error, blockers}) and a rolled back run exit 1 with their JSON on stdout.
fn answer(stdout: &[u8], stderr: &[u8], status: &str) -> Result<Value, String> {
    if let Ok(value @ Value::Object(_)) = serde_json::from_slice::<Value>(stdout) {
        return Ok(value);
    }
    let text = String::from_utf8_lossy(stderr);
    let text = text.trim();
    Err(text.lines().last().filter(|line| !line.is_empty()).unwrap_or(status).to_owned())
}

// Also used by the one-time move of the Deck's own folder (migrate.rs).
pub(crate) fn run_script(script: &Path, home: &Path, args: &[String]) -> Result<Value, String> {
    let mut command = Command::new("python");
    command.arg("-u").arg(script).args(args);
    // Never inside the folder being moved: Windows locks a process's current directory.
    command.current_dir(home).env("NoDefaultCurrentDirectoryInExePath", "1").env("PYTHONUTF8", "1").stdin(Stdio::null());
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        command.creation_flags(0x08000000); // CREATE_NO_WINDOW
    }
    // No timeout: killing the script halfway through a move would skip its rollback.
    let out = command.output().map_err(|error| error.to_string())?;
    answer(&out.stdout, &out.stderr, &out.status.to_string())
}

fn with_move_request<T>(
    from: &str,
    to: &str,
    run: impl FnOnce(MoveRequest<'_>) -> Result<T, String>,
) -> Result<T, String> {
    let home = std::env::var_os(if cfg!(windows) { "USERPROFILE" } else { "HOME" }).map(PathBuf::from).ok_or_else(|| crate::i18n::t("error.no-user-folder", &[]))?;
    let (Some(from), Some(to)) = (absolute(from, &home), absolute(to, &home)) else { return Err(invalid()) };
    let locations = Locations {
        home,
        appdata: std::env::var_os("APPDATA").map(PathBuf::from),
        local_appdata: std::env::var_os("LOCALAPPDATA").map(PathBuf::from),
    };
    run(MoveRequest {
        locations: &locations,
        path: &from,
        to: Some(&to),
        cwd: &locations.home,
        from_deck: true,
        close_apps: &[],
        reopen: false,
        conflict: ConflictMode::default(),
        group_folders: None,
    })
}

fn run_move(request: MoveRequest<'_>, dry_run: bool, progress: impl FnMut(MoveProgress)) -> Result<Value, String> {
    // Unexpected failures stay Err so the renderer can distinguish them from refusals.
    folder_move::run(request, dry_run, progress).map_err(one_line)
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct MoveRun {
    from: String,
    to: String,
    conflict: Option<ConflictMode>,
    group_folders: Option<GroupFolders>,
    reviewed: Option<ReviewedMove>,
    approved: HashSet<String>,
    reopen: bool,
    owners: Vec<Owner>,
    undo: Option<Vec<OwnerMove>>,
    #[serde(default)]
    chat_folders: HashSet<String>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct ReviewedMove {
    #[serde(default)]
    destination: Value,
    #[serde(default)]
    to: Value,
    #[serde(default)]
    group_folders: Value,
}

fn destination_changed(dry: &Value, reviewed: &ReviewedMove) -> bool {
    fn groups(value: &Value) -> Option<&Value> {
        (!value.is_null() && !value.as_object().is_some_and(|groups| groups.is_empty())).then_some(value)
    }
    dry["destination"] != reviewed.destination || dry["to"] != reviewed.to
        || groups(&dry["group_folders"]) != groups(&reviewed.group_folders)
}

#[derive(Default)]
struct ClosePlan {
    pids: Vec<u32>,
    unapproved: Vec<String>,
    all_have_pids: bool,
}

fn blocker_pid(blocker: &Value) -> Option<u32> {
    blocker["pid"].as_f64()
        .filter(|&pid| pid > 0.0 && pid <= f64::from(u32::MAX) && pid.fract() == 0.0)
        .map(|pid| pid as u32)
}

fn close_plan(review: &Value, approved: &HashSet<String>) -> ClosePlan {
    let mut plan = ClosePlan { all_have_pids: true, ..Default::default() };
    for blocker in review["blockers"].as_array().into_iter().flatten() {
        let pid = blocker_pid(blocker);
        plan.all_have_pids &= pid.is_some();
        let app = blocker["app"].as_str().unwrap_or_default();
        if let Some(pid) = pid.filter(|_| approved.contains(app)) {
            plan.pids.push(pid);
        } else if !plan.unapproved.iter().any(|name| name == app) {
            plan.unapproved.push(app.to_owned());
        }
    }
    plan
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct Owner {
    id: String,
    kind: String,
    name: String,
    path: Option<String>,
    folder: Option<String>,
    // A workspace showing the folder of one of its chats follows that chat, so the move assigns it nothing.
    #[serde(default)]
    from_chats: bool,
}

#[derive(Clone, Debug, Deserialize, PartialEq, Serialize)]
pub(crate) struct OwnerMove {
    pub id: String,
    pub kind: String,
    pub name: String,
    pub previous: Option<String>,
    pub folder: Option<String>,
    path: String,
    how: OwnerMoveKind,
}

#[derive(Clone, Debug, Deserialize, PartialEq, Serialize)]
#[serde(rename_all = "lowercase")]
enum OwnerMoveKind {
    Same,
    Subfolder,
    Default,
    Inherited,
}

fn expand_home(path: &str, home: &str) -> String {
    let path = crate::session_views::clean_path(path);
    match path.strip_prefix('~').filter(|rest| rest.is_empty() || rest.starts_with('/')) {
        Some(rest) => format!("{}{rest}", home.strip_suffix('/').unwrap_or(home)),
        None => path,
    }
}

fn owner_moves(items: Vec<Owner>, from: &str, to: &str, home: &str) -> Vec<OwnerMove> {
    let from = expand_home(from, home);
    let from = from.trim_end_matches('/');
    let key = from.to_lowercase();
    if key.is_empty() { return Vec::new(); }
    let prefix = format!("{key}/");
    let to = expand_home(to, home);
    let to = to.trim_end_matches('/');
    items.into_iter().filter_map(|item| {
        if item.kind == "chat" { return None; }
        let path = expand_home(item.path.as_deref()?, home);
        let path = path.trim_end_matches('/');
        let path_key = path.to_lowercase();
        let same = path_key == key;
        if !same && !path_key.starts_with(&prefix) { return None; }
        // The renderer sliced the original path at the source length in UTF-16 code units.
        let rest: Vec<_> = path.encode_utf16().skip(from.encode_utf16().count()).collect();
        let next = format!("{to}{}", String::from_utf16_lossy(&rest));
        let stored = item.folder.as_ref().is_some_and(|folder| !folder.is_empty());
        let how = match (stored, same, item.kind.as_str()) {
            (true, true, _) => OwnerMoveKind::Same,
            (true, false, _) => OwnerMoveKind::Subfolder,
            (false, _, "workspace") if !item.from_chats => OwnerMoveKind::Default,
            _ => OwnerMoveKind::Inherited,
        };
        Some(OwnerMove {
            id: item.id,
            kind: item.kind,
            name: item.name,
            previous: item.folder,
            folder: (how != OwnerMoveKind::Inherited).then(|| next.clone()),
            path: next,
            how,
        })
    }).collect()
}

#[derive(Serialize)]
#[serde(tag = "status", rename_all = "camelCase", rename_all_fields = "camelCase")]
pub(crate) enum MoveRunResult {
    DestinationChanged { destination: Value },
    Unapproved { review: Value, apps: Vec<String>, all_have_pids: bool },
    Error { error: String, unknown: bool },
    Finished {
        review: Value,
        outcome: Value,
        from: String,
        to: String,
        owners: Vec<OwnerMove>,
        save_error: Option<String>,
    },
}

const PROGRESS_EVENT: &str = "projects:move-progress";
const STEP_EVENT: &str = "projects:move-step";
const CHECK_EVENT: &str = "projects:check-progress";

#[tauri::command]
pub async fn projects_move_run(app: AppHandle, movement: MoveRun) -> MoveRunResult {
    use std::sync::atomic::AtomicBool;

    // The run reads everything again; nothing a check read is used or left behind.
    drop_scan(&SCAN);

    let running = Arc::new(AtomicBool::new(false));
    let started = running.clone();
    let events = app.clone();
    let undoing = movement.undo.is_some();
    let result = tauri::async_runtime::spawn_blocking(move || {
        with_move_request(&movement.from, &movement.to, |request| {
            let chats = events.state::<crate::chat::Chats>();
            let index = events.state::<crate::index::Index>();
            let chat_folders: Vec<_> = movement.chat_folders.iter()
                .filter(|cwd| chats.knows_cwd(&index, cwd) && Path::new(cwd).is_dir())
                .filter_map(|cwd| folder_move::relative(Path::new(cwd), request.path))
                .filter(|path| path.components().all(|part| matches!(part, Component::Normal(_))))
                .collect();
            let request = MoveRequest {
                conflict: movement.conflict.unwrap_or_default(),
                group_folders: movement.group_folders.as_ref(),
                ..request
            };
            let dry = run_move(request, true, |_| {})?;
            if !undoing && destination_changed(&dry, movement.reviewed.as_ref().ok_or_else(invalid)?) {
                return Ok(MoveRunResult::DestinationChanged { destination: dry["destination"].clone() });
            }
            if let Some(error) = dry["error"].as_str().filter(|error| !error.is_empty()) {
                return Err(error.to_owned());
            }
            let review = folder_move::view::review(&dry);
            let plan = close_plan(&review, &movement.approved);
            if !plan.unapproved.is_empty() {
                return Ok(MoveRunResult::Unapproved {
                    review, apps: plan.unapproved, all_have_pids: plan.all_have_pids,
                });
            }
            let _ = events.emit(STEP_EVENT, [if undoing { "undo-move" } else { "run" }]);
            started.store(true, Ordering::Relaxed);
            let result = run_move(MoveRequest {
                close_apps: &plan.pids,
                reopen: movement.reopen && !plan.pids.is_empty(),
                ..request
            }, false, |mut progress| {
                if undoing && progress.percent < 100 {
                    progress.percent = progress.percent.min(95);
                }
                let _ = events.emit(PROGRESS_EVENT, [progress]);
            })?;
            let outcome = folder_move::view::outcome(&result);
            let home = crate::session_views::clean_path(&request.locations.home.to_string_lossy());
            let path = |key: &str, input: &str| {
                result[key].as_str().or_else(|| review[key].as_str().filter(|path| !path.is_empty()))
                    .map_or_else(|| expand_home(input, &home), crate::session_views::clean_path)
            };
            let from = path("from", &movement.from);
            let to = path("to", &movement.to);
            let owners = if outcome["ok"] == true {
                // Carry over only known chat folders that the move put under its actual destination.
                for folder in chat_folders {
                    let moved = Path::new(&to).join(folder);
                    if moved.is_dir() { chats.pick(moved); }
                }
                movement.undo.unwrap_or_else(|| owner_moves(movement.owners, &from, &to, &home))
            } else {
                Vec::new()
            };
            Ok(MoveRunResult::Finished { review, outcome, from, to, owners, save_error: None })
        })
    }).await;
    // A real run always clears its progress, even if the worker fails.
    let unknown = running.load(Ordering::Relaxed);
    if unknown { let _ = app.emit(PROGRESS_EVENT, [Value::Null]); }
    match result.map_err(|error| error.to_string()).and_then(|result| result) {
        Ok(MoveRunResult::Finished { review, outcome, from, to, owners, .. }) => {
            let save_error = if outcome["ok"] == true {
                let _ = app.emit(STEP_EVENT, [if undoing { "undo-reopen" } else { "save" }]);
                crate::index::save_folder_move(&app, PathBuf::from(&from), PathBuf::from(&to), owners.clone(), undoing).await.err()
            } else {
                None
            };
            MoveRunResult::Finished { review, outcome, from, to, owners, save_error }
        }
        Ok(result) => result,
        Err(error) => MoveRunResult::Error { error, unknown },
    }
}

#[derive(Default, Serialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct MoveCheck {
    destination: Value,
    conflict: Option<ConflictMode>,
    model: Option<Value>,
    error: Option<String>,
    check_error: Option<String>,
    destination_changed: bool,
    back_to_destination: bool,
    approved: Vec<String>,
    cancelled: bool,
}

// The one scan kept: checks of the same source share what it read.
struct Scan {
    job: Arc<folder_move::Job>,
    source: String,
    // The newest check's ticket; older checks are cancelled.
    latest: AtomicU64,
    running: AtomicUsize,
    turn: Mutex<()>,
}

type Slot = Mutex<Option<Arc<Scan>>>;

static SCAN: Slot = Mutex::new(None);

fn locked<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(PoisonError::into_inner)
}

/// Takes a place in the scan of `source`, starting one if needed. A newer check of the same source
/// keeps the running scan; another source cancels it.
fn join_scan(
    slot: &Slot,
    source: &Path,
    check: u32,
    fresh: bool,
    start: impl FnOnce(&folder_move::Job),
) -> (Arc<Scan>, u64) {
    let source = folder_move::path_key(source);
    let mut slot = locked(slot);
    let kept = slot
        .as_ref()
        .filter(|scan| {
            scan.source == source
                && !scan.job.cancelled()
                && (!fresh || scan.running.load(Ordering::SeqCst) > 0)
        })
        .cloned();
    let scan = kept.unwrap_or_else(|| {
        if let Some(old) = slot.take() {
            old.job.cancel();
        }
        let job = Arc::new(folder_move::Job::new());
        start(&job);
        Arc::new(Scan {
            job,
            source,
            latest: AtomicU64::new(0),
            running: AtomicUsize::new(0),
            turn: Mutex::new(()),
        })
    });
    if scan.running.fetch_add(1, Ordering::SeqCst) == 0 {
        scan.job.restart();
    }
    let ticket = scan.latest.fetch_add(1, Ordering::SeqCst) + 1;
    scan.job.set_check(check);
    *slot = Some(scan.clone());
    (scan, ticket)
}

fn drop_scan(slot: &Slot) {
    if let Some(scan) = locked(slot).take() {
        scan.job.cancel();
    }
}

// Gives the place back even if the check panics.
struct Running<'a>(&'a AtomicUsize);

impl Drop for Running<'_> {
    fn drop(&mut self) {
        self.0.fetch_sub(1, Ordering::SeqCst);
    }
}

fn run_check(
    scan: &Scan,
    ticket: u64,
    conflict: Option<ConflictMode>,
    reviewing: bool,
    mut dry_run: impl FnMut(ConflictMode) -> Result<Value, String>,
) -> Result<MoveCheck, String> {
    let _running = Running(&scan.running);
    let stale = || scan.job.cancelled() || scan.latest.load(Ordering::SeqCst) != ticket;
    let cancelled = || MoveCheck { cancelled: true, ..Default::default() };
    // One check reads at a time: a newer one waits and then finds it read.
    let _turn = locked(&scan.turn);
    if stale() {
        return Ok(cancelled());
    }
    let result = check_move(conflict, reviewing, |conflict| {
        if stale() {
            return Err("the check was cancelled".to_owned());
        }
        dry_run(conflict)
    });
    if stale() {
        return Ok(cancelled());
    }
    scan.job.finish();
    result
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct MoveDestination {
    destination: Value,
    conflict: Option<ConflictMode>,
    error: Option<String>,
    // Set when the source's files must stay where they are; `error` is then about the new folder alone.
    protected: Option<folder_move::Protection>,
}

// The same destination and default conflict as `check_move` gives.
fn destination_answer(
    conflict: Option<ConflictMode>,
    found: Result<Option<Value>, String>,
) -> MoveDestination {
    let (destination, mut error) = match found {
        Ok(found) => (found.unwrap_or(Value::Null), None),
        Err(error) => (Value::Null, Some(error)),
    };
    let conflict = (!destination.is_null()).then_some(conflict.unwrap_or(ConflictMode::Merge));
    if conflict == Some(ConflictMode::Refuse) {
        error = Some(format!(
            "target already exists: {}",
            destination["path"].as_str().unwrap_or_default()
        ));
    }
    MoveDestination { destination, conflict, error, protected: None }
}

fn one_line(error: impl std::fmt::Display) -> String {
    error.to_string().lines().collect::<Vec<_>>().join(" ")
}

fn check_move(
    conflict: Option<ConflictMode>,
    reviewing: bool,
    mut dry_run: impl FnMut(ConflictMode) -> Result<Value, String>,
) -> Result<MoveCheck, String> {
    let mut result = dry_run(conflict.unwrap_or_default())?;
    let mut check = MoveCheck {
        destination: result["destination"].clone(),
        ..Default::default()
    };
    check.conflict = (!check.destination.is_null()).then_some(conflict.unwrap_or(ConflictMode::Merge));
    if reviewing && check.conflict != conflict {
        check.destination_changed = true;
        check.back_to_destination = true;
        return Ok(check);
    }
    if conflict.is_none() && check.conflict == Some(ConflictMode::Merge) {
        match dry_run(ConflictMode::Merge) {
            Ok(value) => result = value,
            Err(error) => {
                check.check_error = Some(error);
                return Ok(check);
            }
        }
        if result["destination"].is_null() {
            check.destination = Value::Null;
            check.conflict = None;
            check.destination_changed = true;
            return Ok(check);
        }
    }
    if let Some(error) = result["error"].as_str().filter(|error| !error.is_empty()) {
        check.error = Some(error.to_owned());
    } else {
        let model = folder_move::view::review(&result);
        check.destination = model["destination"].clone();
        check.approved = model["blockers"].as_array().into_iter().flatten()
            .filter(|blocker| blocker_pid(blocker).is_some())
            .filter_map(|blocker| blocker["app"].as_str().map(str::to_owned))
            .collect();
        check.model = Some(model);
    }
    Ok(check)
}

#[tauri::command]
pub async fn projects_move_destination(
    from: String,
    to: String,
    conflict: Option<ConflictMode>,
) -> Result<MoveDestination, String> {
    tauri::async_runtime::spawn_blocking(move || {
        let mut protected = None;
        let found = with_move_request(&from, &to, |request| {
            folder_move::destination(MoveRequest { conflict: conflict.unwrap_or_default(), ..request })
                .or_else(|error| match error.downcast_ref::<folder_move::Protected>() {
                    Some(folder) => {
                        protected = Some(folder.0);
                        request.to.and_then(|to| folder_move::unusable(to, &request.locations.home))
                            .map_or(Ok(None), Err)
                    }
                    None => Err(one_line(error)),
                })
        });
        MoveDestination { protected, ..destination_answer(conflict, found) }
    })
    .await
    .map_err(|error| error.to_string())
}

#[tauri::command]
#[allow(clippy::too_many_arguments)]
pub async fn projects_move_check(
    app: AppHandle,
    from: String,
    to: String,
    conflict: Option<ConflictMode>,
    group_folders: Option<GroupFolders>,
    reviewing: bool,
    check: Option<u32>,
    fresh: Option<bool>,
) -> Result<MoveCheck, String> {
    tauri::async_runtime::spawn_blocking(move || {
        with_move_request(&from, &to, |request| {
            let group_folders = if reviewing { group_folders.as_ref() } else { None };
            let (scan, ticket) = join_scan(
                &SCAN,
                request.path,
                check.unwrap_or_default(),
                fresh.unwrap_or_default(),
                |job| {
                    job.on_progress(move |progress| {
                        let _ = app.emit(CHECK_EVENT, [progress]);
                    });
                },
            );
            run_check(&scan, ticket, conflict, reviewing, |conflict| {
                folder_move::check(MoveRequest { conflict, group_folders, ..request }, &scan.job)
                    .map_err(one_line)
            })
        })
    })
    .await
    .map_err(|error| error.to_string())?
}

#[tauri::command]
pub fn projects_move_cancel() {
    drop_scan(&SCAN);
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn compares_the_reviewed_destination_target_and_groups_by_value() {
        let reviewed = serde_json::from_value(json!({
            "destination": {"path": "/new", "merge": {"files": 2, "backup": true}},
            "to": "/new", "groupFolders": {"Team": "/new/Team", "Ops": "/new/Ops"},
        })).unwrap();
        let fresh = json!({
            "destination": {"merge": {"backup": true, "files": 2}, "path": "/new"},
            "to": "/new", "group_folders": {"Ops": "/new/Ops", "Team": "/new/Team"},
        });
        assert!(!destination_changed(&fresh, &reviewed));
        for (key, value) in [
            ("destination", Value::Null), ("to", json!("/other")),
            ("group_folders", json!({"Ops": "/new/Ops (2)", "Team": "/new/Team"})),
        ] {
            let mut changed = fresh.clone();
            changed[key] = value;
            assert!(destination_changed(&changed, &reviewed), "{key}");
        }

        let empty = serde_json::from_value(json!({"destination": null, "to": null, "groupFolders": {}})).unwrap();
        assert!(!destination_changed(&json!({}), &empty));
        let missing = serde_json::from_value(json!({})).unwrap();
        assert!(!destination_changed(&json!({"destination": null, "to": null, "group_folders": {}}), &missing));
    }

    #[test]
    fn close_plan_requires_an_approved_app_and_positive_integer_pid() {
        let approved = HashSet::from(["Editor".to_owned(), "Locked folder".to_owned()]);
        let review = json!({"blockers": [{"app": "Editor", "pid": 71, "exe": "C:\\Editor.exe", "restartable": true}]});
        let plan = close_plan(&review, &approved);
        assert_eq!(plan.pids, [71]);
        assert!(plan.unapproved.is_empty());
        assert!(plan.all_have_pids);
        let plan = close_plan(&review, &HashSet::new());
        assert!(plan.pids.is_empty());
        assert_eq!(plan.unapproved, ["Editor"]);
        assert!(plan.all_have_pids);

        let plan = close_plan(&json!({"blockers": [
            {"app": "Rider", "pid": 9}, {"app": "Locked folder", "pid": null},
            {"app": "Editor", "pid": 72.0}, {"app": "Editor", "pid": 72},
            {"app": "Editor", "pid": 1.5}, {"app": "Editor", "pid": -1},
            {"app": "Editor", "pid": 0}, {"app": "Editor", "pid": "73"},
            {"app": "Rider", "pid": 13}
        ]}), &approved);
        assert_eq!(plan.pids, [72, 72]);
        assert_eq!(plan.unapproved, ["Rider", "Locked folder", "Editor"]);
        assert!(!plan.all_have_pids);
        assert!(close_plan(&json!({}), &approved).all_have_pids);
    }

    #[test]
    fn rebases_only_owners_at_or_under_the_source() {
        use OwnerMoveKind::*;
        let items = serde_json::from_value(json!([
            {"id": "workspace:app", "kind": "workspace", "name": "App", "folder": null, "path": "~/Projects/App"},
            {"id": "workspace:chats", "kind": "workspace", "name": "Chats", "folder": null, "path": "~/Projects/App", "fromChats": true},
            {"id": "group:infra", "kind": "group", "name": "Infra", "folder": null, "path": "~/Projects/App"},
            {"id": "group:deploys", "kind": "group", "name": "Deploys", "folder": "C:/Users/a/Projects/App/Deploys", "path": "c:\\users\\a\\projects\\app\\Deploys"},
            {"id": "group:same", "kind": "group", "name": "Same", "folder": "~/PROJECTS/APP", "path": "~/PROJECTS/APP/"},
            {"id": "group:far", "kind": "group", "name": "Far", "folder": "D:/Far", "path": "D:/Far"},
            {"id": "group:sibling", "kind": "group", "name": "Sibling", "path": "~/Projects/App2"},
            {"id": "group:empty", "kind": "group", "name": "Empty", "path": ""},
            {"id": "chat:1", "kind": "chat", "name": "Chat", "path": "~/Projects/App"}
        ])).unwrap();
        let moves = owner_moves(items, "~/Projects/App", "D:/Work/App", "C:/Users/a");
        let actual: Vec<_> = moves.iter().map(|owner| (
            owner.id.as_str(), &owner.how, owner.folder.as_deref(), owner.path.as_str(), owner.previous.as_deref(),
        )).collect();
        assert_eq!(actual, [
            ("workspace:app", &Default, Some("D:/Work/App"), "D:/Work/App", None),
            ("workspace:chats", &Inherited, None, "D:/Work/App", None),
            ("group:infra", &Inherited, None, "D:/Work/App", None),
            ("group:deploys", &Subfolder, Some("D:/Work/App/Deploys"), "D:/Work/App/Deploys", Some("C:/Users/a/Projects/App/Deploys")),
            ("group:same", &Same, Some("D:/Work/App"), "D:/Work/App", Some("~/PROJECTS/APP")),
        ]);
        assert_eq!(expand_home("~/Code", "C:/Users/a"), "C:/Users/a/Code");
        assert_eq!(expand_home("~", "/home/a/"), "/home/a");
        assert_eq!(expand_home("~other/Code", "/home/a"), "~other/Code");
    }

    #[test]
    fn check_without_destination() {
        let check = check_move(None, false, |mode| {
            assert!(mode == ConflictMode::Refuse);
            Ok(json!({"to": "/new"}))
        }).unwrap();
        assert!(check.destination.is_null());
        assert!(check.conflict.is_none());
        assert!(!check.destination_changed);
        assert_eq!(check.model.unwrap()["to"], "/new");
    }

    #[test]
    fn check_defaults_to_merge() {
        let destination = json!({"path": "/new"});
        let mut modes = Vec::new();
        let check = check_move(None, false, |mode| {
            modes.push(mode);
            Ok(match mode {
                ConflictMode::Refuse => json!({"error": "target already exists: /new", "destination": destination}),
                ConflictMode::Merge => json!({"to": "/new", "destination": destination}),
                _ => unreachable!(),
            })
        }).unwrap();
        assert!(modes == [ConflictMode::Refuse, ConflictMode::Merge]);
        assert!(check.conflict == Some(ConflictMode::Merge));
        assert_eq!(check.destination, destination);
        assert_eq!(check.model.unwrap()["to"], "/new");
        assert!(check.error.is_none());
    }

    #[test]
    fn check_clears_conflict_when_destination_disappears() {
        let check = check_move(Some(ConflictMode::Replace), false, |mode| {
            assert!(mode == ConflictMode::Replace);
            Ok(json!({"to": "/new"}))
        }).unwrap();
        assert!(check.destination.is_null());
        assert!(check.conflict.is_none());
        assert!(!check.destination_changed);
        assert_eq!(check.model.unwrap()["to"], "/new");
    }

    #[test]
    fn check_returns_to_destination_when_it_changes_during_review() {
        let destination = json!({"path": "/new"});
        for (chosen, found, resolved) in [
            (None, destination, Some(ConflictMode::Merge)),
            (Some(ConflictMode::Separate), Value::Null, None),
        ] {
            let mut calls = 0;
            let check = check_move(chosen, true, |mode| {
                calls += 1;
                assert!(mode == chosen.unwrap_or_default());
                Ok(json!({"destination": found}))
            }).unwrap();
            assert_eq!(calls, 1);
            assert_eq!(check.destination, found);
            assert!(check.conflict == resolved);
            assert!(check.destination_changed && check.back_to_destination);
            assert!(check.model.is_none());
        }
    }

    #[test]
    fn check_passes_through_refusal() {
        let error = "Cannot move: C:\\Work\\App is locked.";
        let check = check_move(None, false, |_| Ok(json!({"error": error}))).unwrap();
        assert_eq!(check.error.as_deref(), Some(error));
        assert!(check.model.is_none());
        assert!(check.approved.is_empty());
    }

    #[test]
    fn check_approves_only_blockers_with_a_pid() {
        let check = check_move(None, false, |_| Ok(json!({"blockers": [
            {"app": "Editor", "pid": 71},
            {"app": "Locked folder", "pid": null},
            {"app": "Manual"},
            {"app": "Idle", "pid": 0},
            {"app": "Terminal", "pid": 9, "restartable": false},
        ]}))).unwrap();
        assert_eq!(check.approved, ["Editor", "Terminal"]);
    }

    #[test]
    fn check_detects_destination_disappearing_between_dry_runs() {
        let check = check_move(None, false, |mode| Ok(match mode {
            ConflictMode::Refuse => json!({"destination": {"path": "/new"}}),
            ConflictMode::Merge => json!({"to": "/new"}),
            _ => unreachable!(),
        })).unwrap();
        assert!(check.destination.is_null());
        assert!(check.conflict.is_none());
        assert!(check.destination_changed);
        assert!(!check.back_to_destination);
        assert!(check.model.is_none());
    }

    #[test]
    fn check_keeps_destination_if_second_dry_run_fails() {
        let destination = json!({"path": "/new"});
        let check = check_move(None, false, |mode| match mode {
            ConflictMode::Refuse => Ok(json!({"destination": destination})),
            ConflictMode::Merge => Err("Access denied".to_owned()),
            _ => unreachable!(),
        }).unwrap();
        assert_eq!(check.destination, destination);
        assert!(check.conflict == Some(ConflictMode::Merge));
        assert_eq!(check.check_error.as_deref(), Some("Access denied"));
        assert!(check.model.is_none());
    }

    #[test]
    fn a_newer_check_joins_or_cancels_the_scan() {
        let slot = Slot::default();
        let (first, old) = join_scan(&slot, Path::new("C:/work/app"), 1, false, |_| {});
        let (second, new) = join_scan(&slot, Path::new("C:/work/app"), 2, true, |_| panic!("restarted"));
        assert!(Arc::ptr_eq(&first, &second));
        let check = run_check(&first, old, None, false, |_| panic!("superseded")).unwrap();
        assert!(check.cancelled);
        let check = run_check(&second, new, None, false, |_| Ok(json!({"to": "/new"}))).unwrap();
        assert!(!check.cancelled);
        assert!(check.model.is_some());

        // Finished, so the same source keeps it unless a fresh one is asked for.
        let (kept, _) = join_scan(&slot, Path::new("C:/work/app"), 3, false, |_| panic!("dropped"));
        assert!(Arc::ptr_eq(&first, &kept));
        kept.running.store(0, Ordering::SeqCst);
        let (fresh, _) = join_scan(&slot, Path::new("C:/work/app"), 4, true, |_| {});
        assert!(!Arc::ptr_eq(&first, &fresh));
        assert!(first.job.cancelled());

        let (other, ticket) = join_scan(&slot, Path::new("C:/work/other"), 5, false, |_| {});
        assert!(fresh.job.cancelled());
        let check = run_check(&other, ticket, None, false, |_| {
            drop_scan(&slot);
            Err("stopped".into())
        }).unwrap();
        assert!(check.cancelled);
        assert!(locked(&slot).is_none());
    }

    #[test]
    fn destination_answers_like_the_check() {
        let destination = json!({"path": "/new"});
        let answer = destination_answer(None, Ok(Some(destination.clone())));
        assert!(answer.conflict == Some(ConflictMode::Merge));
        assert_eq!(answer.destination, destination);
        assert!(answer.error.is_none());
        let answer = destination_answer(Some(ConflictMode::Refuse), Ok(Some(destination)));
        assert_eq!(answer.error.as_deref(), Some("target already exists: /new"));
        let answer = destination_answer(Some(ConflictMode::Replace), Ok(None));
        assert!(answer.conflict.is_none() && answer.destination.is_null());
        let answer = destination_answer(None, Err("source is missing: /old".into()));
        assert_eq!(answer.error.as_deref(), Some("source is missing: /old"));
    }

    // Read only, on real folders: set FRUGALE_MEASURE_FROM and FRUGALE_MEASURE_TO, then run
    // `cargo test --release measures_real_check -- --ignored --nocapture`.
    #[test]
    #[ignore]
    fn measures_real_check() {
        let from = std::env::var("FRUGALE_MEASURE_FROM").expect("FRUGALE_MEASURE_FROM");
        let to = std::env::var("FRUGALE_MEASURE_TO").expect("FRUGALE_MEASURE_TO");
        with_move_request(&from, &to, |request| {
            let slot = Slot::default();
            for label in ["fresh", "cached"] {
                let (scan, ticket) = join_scan(&slot, request.path, 1, false, |_| {});
                let start = std::time::Instant::now();
                let check = run_check(&scan, ticket, None, false, |conflict| {
                    folder_move::check(MoveRequest { conflict, ..request }, &scan.job).map_err(one_line)
                })?;
                let total = start.elapsed();
                for (stage, time) in scan.job.take_times() {
                    eprintln!("{label} {stage}: {} ms", time.as_millis());
                }
                if let Ok(path) = std::env::var("FRUGALE_MEASURE_MODEL") {
                    std::fs::write(path, json!(check.model).to_string()).map_err(one_line)?;
                }
                let skipped = check.check_error.or(check.error);
                eprintln!("{label} total: {} ms, error: {skipped:?}", total.as_millis());
            }
            Ok(())
        })
        .unwrap();
    }

    #[test]
    fn move_arguments() {
        let (from, to) = (Path::new("C:\\work\\move me"), Path::new("D:\\new & place"));
        assert_eq!(move_args(from, to, true, &[71], true), ["move", "C:\\work\\move me", "--to", "D:\\new & place", "--dry-run", "--json", "--from-deck"]);
        assert_eq!(move_args(from, to, false, &[], false), ["move", "C:\\work\\move me", "--to", "D:\\new & place", "--json", "--from-deck"]);
        assert_eq!(move_args(from, to, false, &[71, 9], true), ["move", "C:\\work\\move me", "--to", "D:\\new & place", "--json", "--from-deck", "--close-apps", "71,9", "--reopen"]);
    }

    #[test]
    fn paths_are_absolute() {
        let home = std::env::temp_dir();
        assert_eq!(absolute("~", &home), Some(home.clone()));
        assert_eq!(absolute("~/Code", &home), Some(home.join("Code")));
        assert_eq!(absolute("--reopen", &home), None);
        assert_eq!(absolute("relative/folder", &home), None);
        assert_eq!(absolute("", &home), None);
    }

    #[test]
    fn json_wins_over_the_exit_code() {
        let refused = br#"{"error":"target exists","blockers":[]}"#;
        assert_eq!(answer(refused, b"", "exit code: 1"), Ok(json!({"error": "target exists", "blockers": []})));
        assert_eq!(answer(b"", b"Traceback\nboom\n", "exit code: 1"), Err("boom".into()));
        assert_eq!(answer(b"", b"", "exit code: 2"), Err("exit code: 2".into()));
    }
}
