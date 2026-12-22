use crate::folder_move::{self, ConflictMode, GroupFolders, Locations, MoveProgress, MoveRequest};
use serde::Serialize;
use serde_json::Value;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use tauri::{AppHandle, Emitter};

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
    folder_move::run(request, dry_run, progress)
        .map_err(|error| error.to_string().lines().collect::<Vec<_>>().join(" "))
}

#[tauri::command]
pub async fn projects_move(
    app: AppHandle,
    from: String,
    to: String,
    dry_run: bool,
    close_apps: Vec<u32>,
    reopen: bool,
    conflict: Option<ConflictMode>,
    group_folders: Option<GroupFolders>,
) -> Result<Value, String> {
    const PROGRESS_EVENT: &str = "projects:move-progress";
    let events = app.clone();
    let result = tauri::async_runtime::spawn_blocking(move || {
        with_move_request(&from, &to, |request| {
            let request = MoveRequest {
                close_apps: &close_apps,
                reopen,
                conflict: conflict.unwrap_or_default(),
                group_folders: group_folders.as_ref(),
                ..request
            };
            let mut value = run_move(request, dry_run, |progress| {
                if !dry_run {
                    let _ = events.emit(PROGRESS_EVENT, [progress]);
                }
            })?;
            // The dialog reads review from a dry run and outcome from a move.
            if dry_run {
                value["review"] = folder_move::view::review(&value);
            } else {
                value["outcome"] = folder_move::view::outcome(&value);
            }
            Ok(value)
        })
    })
    .await;
    if !dry_run {
        let _ = app.emit(PROGRESS_EVENT, [Value::Null]);
    }
    result.map_err(|error| error.to_string())?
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
            .filter(|blocker| blocker["pid"].as_u64().is_some_and(|pid| pid != 0))
            .filter_map(|blocker| blocker["app"].as_str().map(str::to_owned))
            .collect();
        check.model = Some(model);
    }
    Ok(check)
}

#[tauri::command]
pub async fn projects_move_check(
    from: String,
    to: String,
    conflict: Option<ConflictMode>,
    group_folders: Option<GroupFolders>,
    reviewing: bool,
) -> Result<MoveCheck, String> {
    tauri::async_runtime::spawn_blocking(move || {
        with_move_request(&from, &to, |request| {
            let group_folders = if reviewing { group_folders.as_ref() } else { None };
            check_move(conflict, reviewing, |conflict| {
                run_move(MoveRequest { conflict, group_folders, ..request }, true, |_| {})
            })
        })
    })
    .await
    .map_err(|error| error.to_string())?
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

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
