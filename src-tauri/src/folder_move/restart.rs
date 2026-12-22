use super::apps::{move_item, AppPlan};
use super::backup::UndoHooks;
use super::config::SavedPaths;
use super::filesystem::{check_windows_locks, Tree};
use super::git::{repair_worktrees, Worktrees};
use super::one_line;
use super::sessions::SessionPlan;
use anyhow::{bail, ensure, Result};
use serde_json::{json, Value};
use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::time::SystemTime;

const OWNERS: &[&str] = &[
    "Frugale Deck",
    "JetBrains",
    "Antigravity",
    "Code",
    "Cursor",
    "Codex",
    "ModrinthApp",
    "VS 2019",
];

pub(super) fn known_owner(owner: &str) -> bool {
    OWNERS.contains(&owner)
}

pub(super) fn owner_process(owner: &str, name: &str) -> bool {
    let lower = name.to_lowercase();
    let name = lower.strip_suffix(".exe").unwrap_or(&lower);
    match owner {
        "Frugale Deck" => matches!(name, "frugal-deck" | "frugale-deck"),
        "JetBrains" => matches!(
            name.strip_suffix("64").unwrap_or(name),
            "idea"
                | "pycharm"
                | "pycharm-ce"
                | "clion"
                | "goland"
                | "webstorm"
                | "phpstorm"
                | "rubymine"
                | "rider"
                | "datagrip"
                | "dataspell"
                | "rustrover"
                | "aqua"
                | "fleet"
                | "gateway"
                | "writerside"
                | "studio"
                | "jetbrains_client"
        ),
        "ModrinthApp" => matches!(name, "modrinth" | "modrinthapp" | "modrinth app"),
        "VS 2019" => name == "devenv",
        owner if known_owner(owner) => name.eq_ignore_ascii_case(owner),
        _ => {
            let normalized = |text: &str| {
                text.to_lowercase()
                    .chars()
                    .filter(|c| c.is_alphanumeric())
                    .collect::<String>()
            };
            let owner = owner.to_lowercase();
            normalized(owner.strip_suffix(".exe").unwrap_or(&owner)) == normalized(name)
        }
    }
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
struct ProcessDetails {
    exe: Option<String>,
    cmdline: Option<String>,
    args: Vec<String>,
    cwd: Option<String>,
}

impl ProcessDetails {
    fn rewritten(&self, paths: &SavedPaths, cwd: Option<&Path>) -> Self {
        let rewrite = |s: &String| paths.rewrite(s).0;
        Self {
            exe: self.exe.as_ref().map(rewrite),
            cmdline: self.cmdline.clone(),
            args: self.args.iter().map(rewrite).collect(),
            cwd: self
                .cwd
                .as_ref()
                .map(rewrite)
                .or_else(|| cwd.map(|path| path.to_string_lossy().into_owned())),
        }
    }
}

fn blocker(
    app: &str,
    pid: Option<u32>,
    restartable: bool,
    info: &ProcessDetails,
    paths: Option<&SavedPaths>,
) -> Value {
    let new = paths.map_or_else(|| info.clone(), |paths| info.rewritten(paths, None));
    let relaunch = paths.is_some() && info.exe.is_some() && (new != *info || info.cwd.is_none());
    json!({"app": app, "pid": pid, "exe": info.exe, "cmdline": info.cmdline, "restartable": restartable,
        "reopen": {"via": if restartable && !relaunch { "rm_restart" } else { "relaunch" },
            "exe": new.exe, "args": new.args}})
}

pub(crate) fn message_blocker(message: &str) -> Value {
    blocker(message, None, false, &ProcessDetails::default(), None)
}

pub(crate) fn record_running_apps(blockers: &[Value], items: &mut Vec<Value>) {
    for entry in blockers {
        let pid = entry["pid"]
            .as_u64()
            .map_or_else(|| "None".to_owned(), |pid| pid.to_string());
        if let Some(app) = entry["app"].as_str() {
            move_item(
                items,
                app,
                pid,
                "failed",
                json!({"error": "app is still running"}),
            );
        }
    }
}

fn names_session(args: &[String], session: &str) -> bool {
    args.iter().any(|arg| {
        ["--resume=", "--session-id="]
            .iter()
            .any(|prefix| arg.strip_prefix(prefix) == Some(session))
    }) || args.windows(2).any(|pair| {
        matches!(pair[0].as_str(), "--resume" | "-r" | "--session-id") && pair[1] == session
    })
}

pub(crate) struct Diagnostics {
    pub blockers: Vec<Value>,
    pub open_chats: Vec<String>,
    pub busy: Vec<Value>,
}

fn resources(plan: &AppPlan, entries: &Tree) -> Vec<PathBuf> {
    let files = plan
        .edits
        .iter()
        .filter(|edit| {
            !matches!(
                edit.owner.as_str(),
                "Claude transcripts" | "Frugale Deck" | "Deck settings"
            )
        })
        .map(|edit| edit.path.clone());
    let project = entries
        .iter()
        .filter(|(path, info)| {
            info.is_regular_file()
                && (path.components().count() == 1
                    || path.iter().next().is_some_and(|p| {
                        [".git", ".idea", ".vs"]
                            .iter()
                            .any(|dir| p.eq_ignore_ascii_case(dir))
                    }))
        })
        .map(|(path, _)| plan.source.join(path));
    let mut seen = BTreeSet::new();
    files
        .chain(project)
        .filter(|path| seen.insert(super::path_key(path)))
        .take(128)
        .collect()
}

pub(crate) fn diagnostics(
    plan: &mut AppPlan,
    sessions: &SessionPlan,
    entries: &Tree,
    processes: &BTreeMap<u32, String>,
    from_deck: bool,
    probe_locks: bool,
) -> Diagnostics {
    let rm = platform::file_owners(&resources(plan, entries)).unwrap_or_else(|error| {
        plan.skipped.push(one_line(format!(
            "could not query Restart Manager: {error}"
        )));
        BTreeMap::new()
    });
    let named: BTreeMap<_, _> = processes
        .iter()
        .flat_map(|(&pid, name)| {
            plan.owners
                .iter()
                .filter(move |owner| {
                    !(from_deck && *owner == "Frugale Deck") && owner_process(owner, name)
                })
                .map(move |owner| (pid, owner))
        })
        .collect();
    let claude: BTreeSet<_> = processes
        .iter()
        .filter(|(_, name)| owner_process("claude", name))
        .map(|(&pid, _)| pid)
        .collect();
    let pids: BTreeSet<_> = rm.keys().chain(named.keys()).copied().collect();
    let details: BTreeMap<_, _> = pids
        .union(&claude)
        .map(|&pid| (pid, platform::details(pid)))
        .collect();
    let mut blockers = Vec::new();
    for pid in pids {
        let name = processes.get(&pid).map_or("", String::as_str);
        if claude.contains(&pid)
            || pid == std::process::id()
            || (from_deck && owner_process("Frugale Deck", name))
        {
            continue;
        }
        let (app, restartable) = rm
            .get(&pid)
            .map(|(app, restartable)| (app.as_str(), *restartable))
            .unwrap_or_else(|| (named.get(&pid).map_or("", |owner| owner.as_str()), false));
        let fallback = pid.to_string();
        let app = if !app.is_empty() {
            app
        } else if !name.is_empty() {
            name
        } else {
            &fallback
        };
        blockers.push(blocker(
            app,
            Some(pid),
            restartable,
            &details[&pid],
            Some(&plan.saved),
        ));
    }
    if probe_locks && blockers.is_empty() {
        if let Err(error) = check_windows_locks(&plan.source, entries) {
            let mut lock = message_blocker(&one_line(error));
            lock["lock"] = json!(true);
            blockers.push(lock);
        }
    }
    let now = SystemTime::now();
    let mut open_chats = BTreeSet::new();
    let mut busy = Vec::new();
    for (session, account, mtime) in sessions.chats.values() {
        open_chats.insert(session.clone());
        let pid = claude
            .iter()
            .find(|pid| names_session(&details[pid].args, session));
        let age = now.duration_since(*mtime).map_or_else(
            |err| -err.duration().as_secs_f64(),
            |time| time.as_secs_f64(),
        );
        if age <= 180.0 || pid.is_some() {
            busy.push(json!({"session": session, "account": account, "pid": pid, "last_write_s": age as i64,
                "resume": format!("claude --resume {session}")}));
        }
    }
    Diagnostics {
        blockers,
        open_chats: open_chats.into_iter().collect(),
        busy,
    }
}

pub(crate) struct NativeUndoHooks<'a> {
    pub home: &'a Path,
}

impl UndoHooks for NativeUndoHooks<'_> {
    fn check_apps(&mut self, owners: &[String]) -> Result<Vec<String>> {
        if owners.is_empty() {
            return Ok(Vec::new());
        }
        let processes = match process_list() {
            Ok(processes) => processes,
            Err(error) => return Ok(vec![one_line(error)]),
        };
        let running: BTreeSet<_> = processes
            .into_values()
            .filter(|name| owners.iter().any(|owner| owner_process(owner, name)))
            .collect();
        Ok(if running.is_empty() {
            Vec::new()
        } else {
            vec![format!(
                "close running apps: {}",
                running.into_iter().collect::<Vec<_>>().join(", ")
            )]
        })
    }

    fn discover_worktrees(&mut self, moved: &Path) -> Result<(PathBuf, Vec<PathBuf>)> {
        let mut blockers = Vec::new();
        let worktrees = Worktrees::discover(moved, self.home, &mut blockers)?;
        ensure!(blockers.is_empty(), "{}", blockers.join("\n"));
        Ok((worktrees.repo, worktrees.paths))
    }

    fn repair_worktrees(&mut self, repo: &Path, worktrees: &[PathBuf]) -> Result<()> {
        repair_worktrees(repo, worktrees)
    }
}

pub(crate) use platform::process_list;

pub(crate) struct ClosedApp {
    app: String,
    pid: u32,
    info: ProcessDetails,
    rm: Option<platform::RestartManager>,
}

pub(crate) fn shutdown_apps(
    pids: &[u32],
    names: &BTreeMap<u32, String>,
    closed: &mut Vec<ClosedApp>,
    standalone: bool,
) -> Option<u32> {
    for &pid in pids {
        if pid == std::process::id()
            || !platform::close(pid, names.get(&pid), closed, standalone).unwrap_or(false)
        {
            return Some(pid);
        }
    }
    None
}

pub(crate) fn close_for_move(
    pids: &[u32],
    names: &BTreeMap<u32, String>,
    source: &Path,
    items: &mut Vec<Value>,
) -> Option<Vec<ClosedApp>> {
    let mut closed = Vec::new();
    if let Some(pid) = shutdown_apps(pids, names, &mut closed, false) {
        let app = names.get(&pid).map_or("Restart Manager", String::as_str);
        move_item(
            items,
            app,
            pid,
            "failed",
            json!({"error": "did not close (unsaved changes or busy)"}),
        );
        reopen_apps(&closed, items, None, Some(source));
        return None;
    }
    Some(closed)
}

pub(crate) fn reopen_apps(
    closed: &[ClosedApp],
    items: &mut Vec<Value>,
    plan: Option<&AppPlan>,
    cwd: Option<&Path>,
) -> bool {
    let mut complete = true;
    for ClosedApp { app, pid, info, rm } in closed {
        let new = plan.map_or_else(|| info.clone(), |plan| info.rewritten(&plan.saved, cwd));
        let launch = || {
            launch_app(
                new.exe.as_deref(),
                &new.args,
                new.cwd.as_deref().map(Path::new).or(cwd),
            )
        };
        let mut extra = Value::Null;
        let result = if let Some(rm) = rm.as_ref().filter(|_| new.exe.is_none() || new == *info) {
            rm.restart().or_else(|error| {
                extra = json!({"note": format!("Restart Manager could not restart it ({}); relaunched with its saved command", one_line(error))});
                launch()
            })
        } else {
            launch()
        };
        match result {
            Ok(()) => move_item(
                items,
                app,
                pid,
                if plan.is_some() {
                    "re-added"
                } else {
                    "restored"
                },
                extra,
            ),
            Err(error) => {
                complete = false;
                move_item(items, app, pid, "failed", json!({"error": one_line(error)}));
            }
        }
    }
    complete
}

pub(crate) fn finish_closed(
    closed: &[ClosedApp],
    items: &mut Vec<Value>,
    plan: &AppPlan,
    reopen: bool,
) {
    if reopen {
        reopen_apps(closed, items, Some(plan), Some(&plan.target));
    } else {
        for app in closed {
            move_item(items, &app.app, app.pid, "updated", Value::Null);
        }
    }
}

fn launch_app(exe: Option<&str>, args: &[String], cwd: Option<&Path>) -> Result<()> {
    let exe = exe
        .map(Path::new)
        .filter(|exe| {
            exe.is_absolute()
                && (!cfg!(windows)
                    || exe
                        .extension()
                        .is_some_and(|s| s.eq_ignore_ascii_case("exe")))
        })
        .ok_or_else(|| anyhow::anyhow!("application executable is unavailable"))?;
    let mut command = Command::new(exe);
    command.args(args);
    if let Some(cwd) = cwd {
        command.current_dir(cwd);
    }
    command
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()?;
    Ok(())
}

pub(super) fn readd_github(target: &Path) -> (&'static str, Value) {
    let extensions = if cfg!(windows) {
        std::env::var("PATHEXT").unwrap_or_else(|_| ".COM;.EXE;.BAT;.CMD".to_owned())
    } else {
        String::new()
    };
    let exe = std::env::var_os("PATH").and_then(|search| {
        std::env::split_paths(&search).find_map(|dir| {
            extensions
                .split(';')
                .map(|ext| dir.join(format!("github{ext}")))
                .find(|path| path.is_file())
        })
    });
    let Some(exe) = exe else {
        return ("skipped", json!({"needs_click": true}));
    };
    let result = (|| {
        let exe = super::filesystem::absolute(&exe)?;
        let path = target.to_string_lossy();
        #[cfg(windows)]
        if exe
            .extension()
            .is_some_and(|s| s.eq_ignore_ascii_case("bat") || s.eq_ignore_ascii_case("cmd"))
        {
            use std::os::windows::process::CommandExt;
            ensure!(
                !exe.to_string_lossy().contains(['"', '\r', '\n'])
                    && !path.contains(['"', '\r', '\n']),
                "GitHub Desktop CLI cannot quote this path"
            );
            Command::new("cmd.exe")
                .raw_arg(r#"/d /v:off /s /c ""%FRUGALE_GITHUB_CLI%" open "%FRUGALE_GITHUB_REPO%"""#)
                .env("FRUGALE_GITHUB_CLI", exe)
                .env("FRUGALE_GITHUB_REPO", path.as_ref())
                .stdout(Stdio::null())
                .stderr(Stdio::null())
                .spawn()?;
            return Ok(());
        }
        launch_app(exe.to_str(), &["open".to_owned(), path.into_owned()], None)
    })();
    match result {
        Ok(()) => ("re-added", json!({"needs_click": true})),
        Err(error) => (
            "failed",
            json!({"needs_click": true, "error": one_line(error)}),
        ),
    }
}

#[cfg(test)]
pub(super) fn test_rewrite() {
    assert!(owner_process("JetBrains", "pycharm-ce64.EXE"));
    assert!(owner_process("Frugale Deck", "frugal-deck.exe"));
    assert!(!owner_process("Code", "CodeHelper.exe"));
    assert!(owner_process("Other App", "Other_App.exe"));
    assert!(names_session(&["-r".into(), "id".into()], "id"));
    assert!(names_session(&["--session-id=id".into()], "id"));
    assert!(!names_session(&["/folder/id".into()], "id"));
    #[cfg(windows)]
    let (source, target) = (r"C:\old folder", r"D:\new folder");
    #[cfg(not(windows))]
    let (source, target) = ("/old folder", "/new folder");
    let paths = SavedPaths::new(Path::new(source), Path::new(target), false);
    let info = ProcessDetails {
        exe: Some(format!("{source}/app.exe")),
        cmdline: Some(format!("\"{source}/app.exe\" --cwd=\"{source}\"")),
        args: vec![
            format!("--cwd={source}"),
            format!("{source}-other"),
            "keep".into(),
        ],
        cwd: Some(source.into()),
    };
    assert_eq!(
        blocker("Code", Some(123), true, &info, Some(&paths)),
        json!({
            "app":"Code", "pid":123, "exe":info.exe, "cmdline":info.cmdline, "restartable":true,
            "reopen":{"via":"relaunch", "exe":format!("{target}/app.exe"),
                      "args":[format!("--cwd={target}"), format!("{source}-other"), "keep"]}
        })
    );
    assert_eq!(
        blocker("Code", Some(123), true, &info, None)["reopen"]["via"],
        "rm_restart"
    );
    assert_eq!(message_blocker("held")["pid"], Value::Null);
}

#[cfg(windows)]
mod platform {
    use super::*;
    use std::ffi::c_void;
    use std::mem::size_of;
    use std::os::windows::ffi::OsStrExt;
    use std::os::windows::io::{AsRawHandle, FromRawHandle, OwnedHandle};
    use windows::core::{PCWSTR, PWSTR};
    use windows::Win32::Foundation::{
        LocalFree, ERROR_MORE_DATA, ERROR_NO_MORE_FILES, FILETIME, HANDLE, HLOCAL, NTSTATUS,
        UNICODE_STRING, WAIT_OBJECT_0, WIN32_ERROR,
    };
    use windows::Win32::System::Diagnostics::Debug::ReadProcessMemory;
    use windows::Win32::System::Diagnostics::ToolHelp::{
        CreateToolhelp32Snapshot, Process32FirstW, Process32NextW, PROCESSENTRY32W,
        TH32CS_SNAPPROCESS,
    };
    use windows::Win32::System::RestartManager::*;
    use windows::Win32::System::Threading::{
        GetProcessTimes, OpenProcess, QueryFullProcessImageNameW, WaitForSingleObject,
        PROCESS_ACCESS_RIGHTS, PROCESS_NAME_WIN32, PROCESS_QUERY_INFORMATION,
        PROCESS_QUERY_LIMITED_INFORMATION, PROCESS_SYNCHRONIZE, PROCESS_VM_READ,
    };
    use windows::Win32::UI::Shell::CommandLineToArgvW;

    pub(super) struct RestartManager(u32);

    impl Drop for RestartManager {
        fn drop(&mut self) {
            unsafe { RmEndSession(self.0) };
        }
    }

    fn check(operation: &str, code: WIN32_ERROR) -> Result<()> {
        if code.0 == 0 {
            return Ok(());
        }
        bail!(
            "{operation}: {}",
            super::super::windows_error(&std::io::Error::from_raw_os_error(code.0 as i32))
        )
    }

    impl RestartManager {
        fn new() -> Result<Self> {
            let mut id = 0;
            let mut key = [0u16; CCH_RM_SESSION_KEY as usize + 1];
            check("RmStartSession", unsafe {
                RmStartSession(&mut id, None, PWSTR(key.as_mut_ptr()))
            })?;
            Ok(Self(id))
        }

        fn apps(&self) -> Result<Vec<RM_PROCESS_INFO>> {
            let (mut needed, mut count, mut reasons) = (0, 0, 0);
            let mut apps = Vec::new();
            for _ in 0..5 {
                let code = unsafe {
                    RmGetList(
                        self.0,
                        &mut needed,
                        &mut count,
                        (!apps.is_empty()).then(|| apps.as_mut_ptr()),
                        &mut reasons,
                    )
                };
                if code == ERROR_MORE_DATA {
                    count = needed;
                    apps.resize(count as usize, RM_PROCESS_INFO::default());
                } else {
                    check("RmGetList", code)?;
                    apps.truncate(count as usize);
                    return Ok(apps);
                }
            }
            bail!("Restart Manager process list kept changing")
        }

        pub(super) fn restart(&self) -> Result<()> {
            check("RmRestart", unsafe { RmRestart(self.0, None, None) })
        }
    }

    fn wide_string(wide: &[u16]) -> String {
        let length = wide.iter().position(|&u| u == 0).unwrap_or(wide.len());
        String::from_utf16_lossy(&wide[..length])
    }

    fn handle(handle: &OwnedHandle) -> HANDLE {
        HANDLE(handle.as_raw_handle())
    }

    fn open(pid: u32, access: PROCESS_ACCESS_RIGHTS) -> Result<OwnedHandle> {
        let handle = unsafe { OpenProcess(access, false, pid)? };
        Ok(unsafe { OwnedHandle::from_raw_handle(handle.0) })
    }

    pub(crate) fn process_list() -> Result<BTreeMap<u32, String>> {
        let snapshot = unsafe {
            OwnedHandle::from_raw_handle(CreateToolhelp32Snapshot(TH32CS_SNAPPROCESS, 0)?.0)
        };
        let mut row = PROCESSENTRY32W {
            dwSize: size_of::<PROCESSENTRY32W>() as u32,
            ..Default::default()
        };
        let mut next = unsafe { Process32FirstW(handle(&snapshot), &mut row) };
        let mut names = BTreeMap::new();
        while next.is_ok() {
            names.insert(row.th32ProcessID, wide_string(&row.szExeFile));
            next = unsafe { Process32NextW(handle(&snapshot), &mut row) };
        }
        if let Err(error) = next {
            if error.code() != ERROR_NO_MORE_FILES.to_hresult() {
                return Err(error.into());
            }
        }
        Ok(names)
    }

    pub(super) fn file_owners(paths: &[PathBuf]) -> Result<BTreeMap<u32, (String, bool)>> {
        if paths.is_empty() {
            return Ok(BTreeMap::new());
        }
        let rm = RestartManager::new()?;
        let paths: Vec<Vec<u16>> = paths
            .iter()
            .map(|path| path.as_os_str().encode_wide().chain([0]).collect())
            .collect();
        let pointers: Vec<_> = paths.iter().map(|path| PCWSTR(path.as_ptr())).collect();
        check("RmRegisterResources", unsafe {
            RmRegisterResources(rm.0, Some(&pointers), None, None)
        })?;
        Ok(rm
            .apps()?
            .into_iter()
            .map(|row| {
                (
                    row.Process.dwProcessId,
                    (wide_string(&row.strAppName), row.bRestartable.as_bool()),
                )
            })
            .collect())
    }

    fn start(process: HANDLE) -> Result<FILETIME> {
        let [mut started, mut exit, mut kernel, mut user] = [FILETIME::default(); 4];
        unsafe { GetProcessTimes(process, &mut started, &mut exit, &mut kernel, &mut user)? };
        Ok(started)
    }

    windows::core::link!("ntdll.dll" "system" fn NtQueryInformationProcess(process: HANDLE, class: u32,
        info: *mut c_void, bytes: u32, returned: *mut u32) -> NTSTATUS);

    fn command_line(process: HANDLE) -> Option<String> {
        const PROCESS_COMMAND_LINE_INFORMATION: u32 = 60;
        #[repr(C)]
        struct CommandLine {
            header: UNICODE_STRING,
            text: [u16; 32_768],
        }
        let mut buffer = CommandLine {
            header: UNICODE_STRING::default(),
            text: [0; 32_768],
        };
        let mut returned = 0;
        let status = unsafe {
            NtQueryInformationProcess(
                process,
                PROCESS_COMMAND_LINE_INFORMATION,
                (&mut buffer as *mut CommandLine).cast(),
                size_of::<CommandLine>() as u32,
                &mut returned,
            )
        };
        let length = usize::from(buffer.header.Length);
        if status.0 < 0 || length == 0 || length % 2 != 0 {
            return None;
        }
        let offset = (buffer.header.Buffer.0 as usize).checked_sub(buffer.text.as_ptr() as usize)?;
        if offset % 2 != 0
            || offset.checked_add(length)?
                > (returned as usize).saturating_sub(size_of::<UNICODE_STRING>())
        {
            return None;
        }
        let text = buffer.text.get(offset / 2..(offset + length) / 2)?;
        Some(String::from_utf16_lossy(text))
    }

    fn argv(command: &str) -> Vec<String> {
        let command: Vec<_> = command.encode_utf16().chain([0]).collect();
        let mut count = 0;
        unsafe {
            let args = CommandLineToArgvW(PCWSTR(command.as_ptr()), &mut count);
            if args.is_null() {
                return Vec::new();
            }
            let result = std::slice::from_raw_parts(args, count as usize)
                .iter()
                .skip(1)
                .map(|p| p.to_string().unwrap_or_default())
                .collect();
            LocalFree(Some(HLOCAL(args.cast())));
            result
        }
    }

    fn image(process: HANDLE) -> Option<String> {
        let mut image = vec![0; 32_768];
        let mut len = image.len() as u32;
        unsafe {
            QueryFullProcessImageNameW(
                process,
                PROCESS_NAME_WIN32,
                PWSTR(image.as_mut_ptr()),
                &mut len,
            )
            .ok()?
        };
        Some(String::from_utf16_lossy(&image[..len as usize]))
    }

    fn current_dir(process: HANDLE) -> Option<String> {
        // The PEB and process parameters differ for native and WOW64 processes.
        const PROCESS_BASIC_INFORMATION: u32 = 0;
        const PROCESS_WOW64_INFORMATION: u32 = 26;
        let mut basic = [0usize; 6];
        let mut wow64 = 0usize;
        unsafe {
            if NtQueryInformationProcess(
                process,
                PROCESS_BASIC_INFORMATION,
                basic.as_mut_ptr().cast(),
                size_of::<[usize; 6]>() as u32,
                std::ptr::null_mut(),
            )
            .0 < 0
            {
                return None;
            }
            NtQueryInformationProcess(
                process,
                PROCESS_WOW64_INFORMATION,
                (&mut wow64 as *mut usize).cast(),
                size_of::<usize>() as u32,
                std::ptr::null_mut(),
            );
        }
        let (peb, width) = if wow64 == 0 {
            (basic[1], size_of::<usize>())
        } else {
            (wow64, 4)
        };
        let (params, directory) = if width == 8 {
            (0x20, 0x38)
        } else {
            (0x10, 0x24)
        };
        let read = |address: usize, data: &mut [u8]| {
            let mut read = 0;
            unsafe {
                ReadProcessMemory(
                    process,
                    address as *const c_void,
                    data.as_mut_ptr().cast(),
                    data.len(),
                    Some(&mut read),
                )
                .ok()?
            };
            (read == data.len()).then_some(())
        };
        let pointer = |data: &[u8]| {
            let mut bytes = [0; size_of::<usize>()];
            bytes[..width].copy_from_slice(&data[..width]);
            usize::from_le_bytes(bytes)
        };
        let mut params_address = [0; size_of::<usize>()];
        read(peb.checked_add(params)?, &mut params_address[..width])?;
        let mut descriptor = [0; 2 * size_of::<usize>()];
        read(
            pointer(&params_address).checked_add(directory)?,
            &mut descriptor[..2 * width],
        )?;
        let length = usize::from(u16::from_le_bytes([descriptor[0], descriptor[1]]));
        let capacity = usize::from(u16::from_le_bytes([descriptor[2], descriptor[3]]));
        if length == 0 || length > capacity || length % 2 != 0 {
            return None;
        }
        let mut bytes = vec![0; length];
        read(pointer(&descriptor[width..]), &mut bytes)?;
        let units: Vec<_> = bytes
            .chunks_exact(2)
            .map(|b| u16::from_le_bytes([b[0], b[1]]))
            .collect();
        let cwd = String::from_utf16(&units).ok()?;
        (Path::new(&cwd).is_absolute() && !cwd.contains('\0')).then_some(cwd)
    }

    fn inspect(pid: u32, process: HANDLE) -> ProcessDetails {
        let exe = image(process);
        let cmdline = command_line(process);
        let args = cmdline.as_deref().map_or_else(Vec::new, argv);
        let cwd = open(pid, PROCESS_QUERY_INFORMATION | PROCESS_VM_READ)
            .ok()
            .and_then(|other| {
                let a = start(process).ok()?;
                let b = start(handle(&other)).ok()?;
                (a == b).then(|| current_dir(handle(&other))).flatten()
            });
        ProcessDetails {
            exe,
            cmdline,
            args,
            cwd,
        }
    }

    pub(super) fn details(pid: u32) -> ProcessDetails {
        open(pid, PROCESS_QUERY_LIMITED_INFORMATION).map_or_else(
            |_| ProcessDetails::default(),
            |process| inspect(pid, handle(&process)),
        )
    }

    pub(super) fn close(
        pid: u32,
        name: Option<&String>,
        closed: &mut Vec<ClosedApp>,
        standalone: bool,
    ) -> Result<bool> {
        let process = open(pid, PROCESS_SYNCHRONIZE | PROCESS_QUERY_LIMITED_INFORMATION)?;
        let key = RM_UNIQUE_PROCESS {
            dwProcessId: pid,
            ProcessStartTime: start(handle(&process))?,
        };
        let rm = RestartManager::new()?;
        check("RmRegisterResources", unsafe {
            RmRegisterResources(rm.0, None, Some(&[key]), None)
        })?;
        let apps = rm.apps()?;
        let [app] = apps.as_slice() else {
            return Ok(false);
        };
        if app.Process.dwProcessId != pid || app.Process.ProcessStartTime != key.ProcessStartTime {
            return Ok(false);
        }
        let info = inspect(pid, handle(&process));
        let restartable = app.bRestartable.as_bool();
        if info.exe.is_none() && (standalone || !restartable) {
            return Ok(false);
        }
        // Only this process identity is registered. Zero requests graceful shutdown.
        let result = unsafe { RmShutdown(rm.0, 0, None) };
        if unsafe { WaitForSingleObject(handle(&process), 5000) } != WAIT_OBJECT_0 {
            return Ok(false);
        }
        let stopped = result.0 == 0
            && rm.apps().is_ok_and(|rows| {
                !rows
                    .iter()
                    .any(|row| row.AppStatus & RmStatusErrorOnStop.0 as u32 != 0)
            });
        let mut app = wide_string(&app.strAppName);
        if app.is_empty() {
            app = name.cloned().unwrap_or_else(|| pid.to_string());
        }
        closed.push(ClosedApp {
            app,
            pid,
            info,
            rm: restartable.then_some(rm),
        });
        Ok(stopped)
    }
}

#[cfg(not(windows))]
mod platform {
    use super::*;

    pub(super) struct RestartManager;

    impl RestartManager {
        pub(super) fn restart(&self) -> Result<()> {
            bail!("Windows Restart Manager is unavailable")
        }
    }

    pub(crate) fn process_list() -> Result<BTreeMap<u32, String>> {
        let output = crate::accounts::run(
            Command::new("ps").args(["-A", "-o", "pid=", "-o", "comm="]),
            std::time::Duration::from_secs(10),
        )
        .map_err(|err| anyhow::anyhow!("could not check running apps with ps: {err}"))?;
        Ok(String::from_utf8_lossy(&output)
            .lines()
            .filter_map(|line| {
                let (pid, name) = line.trim().split_once(char::is_whitespace)?;
                Some((
                    pid.parse().ok()?,
                    super::super::apps::filename(Path::new(name.trim())).to_owned(),
                ))
            })
            .collect())
    }

    pub(super) fn file_owners(_: &[PathBuf]) -> Result<BTreeMap<u32, (String, bool)>> {
        Ok(BTreeMap::new())
    }

    pub(super) fn details(pid: u32) -> ProcessDetails {
        let proc = PathBuf::from(format!("/proc/{pid}"));
        let link = |name| {
            std::fs::read_link(proc.join(name))
                .ok()
                .map(|path| path.to_string_lossy().into_owned())
        };
        let cmd = std::fs::read(proc.join("cmdline")).unwrap_or_default();
        let command = String::from_utf8_lossy(&cmd);
        let args: Vec<_> = command
            .trim_end_matches('\0')
            .split('\0')
            .map(str::to_owned)
            .collect();
        ProcessDetails {
            exe: link("exe"),
            cwd: link("cwd"),
            cmdline: (!cmd.is_empty()).then(|| args.join(" ")),
            args: args.into_iter().skip(1).collect(),
        }
    }

    pub(super) fn close(
        _: u32,
        _: Option<&String>,
        _: &mut Vec<ClosedApp>,
        _: bool,
    ) -> Result<bool> {
        bail!("Windows Restart Manager is unavailable")
    }
}
