use crate::folder_move::{self, ConflictMode, GroupFolders, Locations, MoveRequest};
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
        let home = std::env::var_os(if cfg!(windows) { "USERPROFILE" } else { "HOME" }).map(PathBuf::from).ok_or_else(|| crate::i18n::t("error.no-user-folder", &[]))?;
        let (Some(from), Some(to)) = (absolute(&from, &home), absolute(&to, &home)) else { return Err(invalid()) };
        let locations = Locations {
            home,
            appdata: std::env::var_os("APPDATA").map(PathBuf::from),
            local_appdata: std::env::var_os("LOCALAPPDATA").map(PathBuf::from),
        };
        let request = MoveRequest {
            locations: &locations,
            path: &from,
            to: Some(&to),
            cwd: &locations.home,
            from_deck: true,
            close_apps: &close_apps,
            reopen,
            conflict: conflict.unwrap_or_default(),
            group_folders: group_folders.as_ref(),
        };
        let result = folder_move::run(request, dry_run, |progress| {
            if !dry_run {
                let _ = events.emit(PROGRESS_EVENT, [progress]);
            }
        });
        // The dialog reads `review` from a dry run and `outcome` from a move.
        let result = result.map(|mut value| {
            if dry_run {
                value["review"] = folder_move::view::review(&value);
            } else {
                value["outcome"] = folder_move::view::outcome(&value);
            }
            value
        });
        // An unexpected failure stays an Err, as a Python traceback did, so the renderer reports an unknown outcome.
        result.map_err(|error| error.to_string().lines().collect::<Vec<_>>().join(" "))
    })
    .await;
    if !dry_run {
        let _ = app.emit(PROGRESS_EVENT, [Value::Null]);
    }
    result.map_err(|error| error.to_string())?
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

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
