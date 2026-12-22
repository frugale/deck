// Frugale Deck's setup: a window in the Deck's style around the NSIS installer from `cargo tauri build`, which runs silently inside it.
// With --uninstall it is also the uninstaller Windows opens (installer.nsh copies it beside the Deck), with the data choices.
#![windows_subsystem = "windows"]

#[path = "../../src-tauri/src/compat.rs"]
#[allow(dead_code)]
mod compat;
mod consolidation;
#[path = "../../src-tauri/src/i18n.rs"]
mod i18n;

use consolidation::*;
use serde_json::{json, Value};
use std::collections::HashSet;
use std::io::Write;
use std::os::windows::process::CommandExt;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::OnceLock;
use std::time::{Duration, Instant};
use tauri::{webview::Color, AppHandle, Emitter, WebviewUrl, WebviewWindow, WebviewWindowBuilder};
use tauri_plugin_dialog::DialogExt;

const NSIS: &[u8] = include_bytes!(env!("DECK_NSIS"));
const VERSION: &str = env!("DECK_VERSION");
const UNINSTALL_KEY: &str = r"Software\Microsoft\Windows\CurrentVersion\Uninstall\Frugale Deck";
// What the Deck was called before the rename: installing replaces it.
const OLD_UNINSTALL_KEY: &str = r"Software\Microsoft\Windows\CurrentVersion\Uninstall\Frugal Deck";
const OLD_NAME: &str = "Frugal Deck";
const OLD_EXE: &str = "frugal-deck.exe";
const EXE: &str = "frugale-deck.exe";
// ShellExecuteEx's error when the administrator prompt is refused.
const CANCELLED: i32 = 0x8007_04C7_u32 as i32;

// The install folder when this runs as the uninstaller, from --from (set by the copy in %TEMP%).
static UNINSTALL_FROM: OnceLock<PathBuf> = OnceLock::new();

fn folder() -> PathBuf {
    std::env::temp_dir().join("frugale-deck-setup")
}

fn write_nsis() -> std::io::Result<PathBuf> {
    std::fs::create_dir_all(folder())?;
    let file = folder().join(format!("Frugale Deck_{VERSION}_x64-setup.exe"));
    std::fs::write(&file, NSIS)?;
    Ok(file)
}

// A registry value of an install's uninstall key, per user first: (mode, value).
fn uninstall_value(key: &str, name: &str) -> Option<(&'static str, String)> {
    [("HKCU", "user"), ("HKLM", "machine")].into_iter().find_map(|(root, mode)| {
        let output = Command::new(system32("reg.exe")).args(["query", &format!("{root}\\{key}"), "/v", name, "/reg:64"]).creation_flags(NO_WINDOW).output().ok()?;
        let text = String::from_utf8_lossy(&output.stdout);
        let line = text.lines().find(|line| line.trim_start().starts_with(name))?;
        // "    DisplayVersion    REG_SZ    0.1.0": the value is what follows the type.
        let value = line.split_once("REG_SZ").or_else(|| line.split_once("REG_EXPAND_SZ"))?.1.trim().to_owned();
        output.status.success().then_some((mode, value))
    })
}

// The install NSIS would update, per user first, with its version.
fn installed() -> Option<Value> {
    uninstall_value(UNINSTALL_KEY, "DisplayVersion").map(|(mode, version)| json!({ "mode": mode, "version": version }))
}

// The install of the Deck under its old name, which installing replaces.
fn old_installed() -> Option<Value> {
    uninstall_value(OLD_UNINSTALL_KEY, "DisplayVersion").map(|(mode, version)| json!({ "mode": mode, "version": version }))
}

// Removes the old-name install: its own uninstaller first (shortcuts, registry entry, program files, administrator task), then
// whatever it left of those. Only program files go; the data folders are never touched.
fn remove_old_install() -> Result<(), String> {
    let Some((mode, _)) = uninstall_value(OLD_UNINSTALL_KEY, "DisplayVersion") else { return Ok(()) };
    let _ = Command::new(system32("taskkill.exe")).args(["/F", "/T", "/IM", OLD_EXE]).creation_flags(NO_WINDOW).status();
    let location = uninstall_value(OLD_UNINSTALL_KEY, "InstallLocation").map(|(_, path)| PathBuf::from(path.trim_matches('"')));
    let default = if mode == "user" { std::env::var_os("LOCALAPPDATA").map(|dir| PathBuf::from(dir).join("Programs").join(OLD_NAME)) } else { std::env::var_os("ProgramFiles").map(|dir| PathBuf::from(dir).join(OLD_NAME)) };
    // Only a folder that holds the old program counts; its uninstaller may ask for administrator rights.
    let program = location.into_iter().chain(default).find(|dir| dir.join(OLD_EXE).is_file() || dir.join("uninstall.exe").is_file());
    if let Some(dir) = &program {
        let uninstaller = dir.join("uninstall.exe");
        if uninstaller.is_file() {
            match run(&uninstaller, "/S") {
                Ok(_) => {}
                Err(error) if error.code().0 == CANCELLED => return Err(i18n::t("error.administrator-permission-not-granted", &[])),
                Err(error) => return Err(i18n::t("setup.error.program-removal", &[("error", &error.message())])),
            }
            // uninstall.exe hands over to a copy of itself and exits at once.
            let start = Instant::now();
            while dir.join(OLD_EXE).exists() && start.elapsed() < Duration::from_secs(60) { std::thread::sleep(Duration::from_millis(250)); }
        }
    }
    // What the uninstaller did not get to (or was not there for): the shortcuts, the registry entry and the program folder.
    let mut errors = Vec::new();
    let under = |var: &str, rest: &str| std::env::var_os(var).map(|dir| PathBuf::from(dir).join(rest));
    let wide: Vec<u8> = OLD_EXE.encode_utf16().flat_map(u16::to_le_bytes).collect();
    let starts_old_exe = |file: &Path| std::fs::read(file).is_ok_and(|bytes| {
        bytes.windows(OLD_EXE.len()).any(|part| part.eq_ignore_ascii_case(OLD_EXE.as_bytes())) || bytes.windows(wide.len()).any(|part| part.eq_ignore_ascii_case(&wide))
    });
    let menus = [under("APPDATA", r"Microsoft\Windows\Start Menu\Programs"), under("ProgramData", r"Microsoft\Windows\Start Menu\Programs"), under("USERPROFILE", "Desktop"), under("PUBLIC", "Desktop")];
    for dir in menus.into_iter().flatten() {
        // Only a shortcut that starts the old exe, never a file of the user's with the same name.
        let file = dir.join(format!("{OLD_NAME}.lnk"));
        if file.is_file() && starts_old_exe(&file) { remove(&file, &mut errors); }
    }
    if let Some(dir) = program.filter(|dir| dir.file_name().is_some_and(|name| name == OLD_NAME)) { remove(&dir, &mut errors); }
    for root in ["HKCU", "HKLM"] {
        let _ = Command::new(system32("reg.exe")).args(["delete", &format!("{root}\\{OLD_UNINSTALL_KEY}"), "/f", "/reg:64"]).creation_flags(NO_WINDOW).output();
    }
    if errors.is_empty() { Ok(()) } else { Err(i18n::t("setup.error.program-removal", &[("error", &errors.join("; "))])) }
}

// The installer asks for administrator rights in its manifest, which CreateProcess refuses and ShellExecute prompts for.
fn run(file: &Path, args: &str) -> windows_core::Result<u32> {
    use windows::Win32::Foundation::CloseHandle;
    use windows::Win32::System::Threading::{GetExitCodeProcess, WaitForSingleObject, INFINITE};
    use windows::Win32::UI::Shell::{ShellExecuteExW, SEE_MASK_NOASYNC, SEE_MASK_NOCLOSEPROCESS, SHELLEXECUTEINFOW};
    use windows_core::{HSTRING, PCWSTR};
    let (file, args, dir) = (HSTRING::from(file), HSTRING::from(args), HSTRING::from(folder().as_path()));
    let mut info = SHELLEXECUTEINFOW {
        cbSize: size_of::<SHELLEXECUTEINFOW>() as u32,
        fMask: SEE_MASK_NOCLOSEPROCESS | SEE_MASK_NOASYNC,
        lpFile: PCWSTR(file.as_ptr()),
        lpParameters: PCWSTR(args.as_ptr()),
        lpDirectory: PCWSTR(dir.as_ptr()),
        ..Default::default()
    };
    let mut code = 0;
    unsafe {
        ShellExecuteExW(&mut info)?;
        WaitForSingleObject(info.hProcess, INFINITE);
        let exit = GetExitCodeProcess(info.hProcess, &mut code);
        let _ = CloseHandle(info.hProcess);
        exit?;
    }
    Ok(code)
}

fn documents() -> Option<PathBuf> {
    use windows::Win32::System::Com::CoTaskMemFree;
    use windows::Win32::UI::Shell::{SHGetKnownFolderPath, FOLDERID_Documents, KF_FLAG_DEFAULT};
    unsafe {
        let path = SHGetKnownFolderPath(&FOLDERID_Documents, KF_FLAG_DEFAULT, None).ok()?;
        let text = path.to_string().ok();
        CoTaskMemFree(Some(path.0 as _));
        text.map(PathBuf::from)
    }
}

// The sessions the Deck started (chat.rs record_session); older ones count as Claude Code's.
fn deck_ids(home: &Path) -> HashSet<String> {
    std::fs::read_to_string(compat::deck_dir(home).join("sessions.txt")).unwrap_or_default()
        .lines().map(|line| line.trim().to_owned()).filter(|line| !line.is_empty()).collect()
}

fn index_files(home: &Path) -> Vec<PathBuf> {
    let deck = compat::deck_dir(home);
    ["deck.db", "deck.db-wal", "deck.db-shm", "sessions.txt"].iter().map(|name| deck.join(name)).collect()
}

// The Deck's settings: its own and the renderer's (ui.json), the WebView2 folder that holds localStorage, and the voice models.
fn settings_paths(home: &Path) -> Vec<PathBuf> {
    let deck = compat::deck_dir(home);
    let mut paths = vec![deck.join("settings.json"), deck.join("ui.json")];
    // The old names stay listed: a Deck that was never started under the new name still has its data there.
    if let Some(roaming) = std::env::var_os("APPDATA").map(PathBuf::from) {
        paths.extend(["hq.frugale.deck", "frugale-deck", "hq.frugal.deck", "frugal-deck"].map(|name| roaming.join(name)));
    }
    if let Some(local) = std::env::var_os("LOCALAPPDATA").map(PathBuf::from) {
        paths.extend(["hq.frugale.deck", "hq.frugal.deck"].map(|name| local.join(name)));
    }
    paths
}

fn ui_file(home: &Path) -> PathBuf {
    compat::deck_dir(home).join("ui.json")
}

// What an earlier install left, for the installer's notice and the uninstaller's choices.
fn data(home: &Path) -> Value {
    let ids = deck_ids(home);
    let (mut deck, mut claude) = ((0, 0), (0, 0));
    for (id, paths) in sessions(home) {
        let bytes: u64 = paths.iter().map(|p| size(p)).sum();
        let total = if ids.contains(&id) { &mut deck } else { &mut claude };
        *total = (total.0 + 1, total.1 + bytes);
    }
    let index = index_files(home);
    let groups = index[0].is_file().then(|| index.iter().map(|p| size(p)).sum::<u64>());
    let settings = settings_paths(home).iter().any(|p| p.exists());
    json!({
        "deck": { "count": deck.0, "bytes": deck.1 },
        "claude": { "count": claude.0, "bytes": claude.1 },
        "groups": groups.map(|bytes| json!({ "bytes": bytes })),
        "settings": settings,
        "language": read_json(&ui_file(home)).and_then(|ui| ui["language"].as_str().map(str::to_owned)),
    })
}

// The folders the installer picks by itself (MultiUser.nsh in installer.nsi): %LOCALAPPDATA%\Programs per user, Program Files for everyone.
fn folders() -> Value {
    let var = |name: &str| std::env::var(name).ok();
    json!({
        "user": var("LOCALAPPDATA").map(|dir| format!(r"{dir}\Programs\Frugale Deck")),
        "machine": var("ProgramFiles").map(|dir| format!(r"{dir}\Frugale Deck")),
        "programFiles": var("ProgramFiles"),
    })
}

#[tauri::command]
async fn info() -> Value {
    let uninstall = UNINSTALL_FROM.get().map(|dir| dir.to_string_lossy().into_owned());
    let home = home().ok();
    json!({
        "version": VERSION,
        "installed": installed().or_else(old_installed),
        "uninstall": uninstall,
        "data": home.as_ref().map(|h| data(h)),
        "folders": folders(),
        "consolidation": home.as_ref().is_some_and(|h| consolidation_file(h).is_file()),
        "components": components(home.as_deref()),
        "opencode": {
            "installed": find_cli("opencode").is_some(),
            "accounts": home.as_ref().is_some_and(|h| frugal_accounts(h).iter().any(|a| a["kind"] == "opencode")),
        },
    })
}

// Same lookup as the Deck's chat.rs find_cli.
fn find_cli(name: &str) -> Option<PathBuf> {
    let path = std::env::var_os("PATH")?;
    std::env::split_paths(&path).find_map(|dir| {
        [format!("{name}.exe"), format!("{name}.cmd"), format!("{name}.bat")].into_iter().map(|name| dir.join(name)).find(|path| path.is_file())
    })
}

fn frugal_accounts(home: &Path) -> Vec<Value> {
    read_json(&crate::compat::data_dir(home).join("accounts.json")).and_then(|data| data["accounts"].as_array().cloned()).unwrap_or_default()
}

// The first line of `<tool> --version` as a bare version ("v24.1.0" and "2.1.5 (Claude Code)" both give the number).
fn version_of(tool: &Path) -> Option<String> {
    let mut child = Command::new(tool).arg("--version").stdin(Stdio::null()).stdout(Stdio::piped()).stderr(Stdio::null()).creation_flags(NO_WINDOW).spawn().ok()?;
    let start = Instant::now();
    let status = loop {
        if let Some(status) = child.try_wait().ok()? { break status; }
        if start.elapsed() > Duration::from_secs(10) { let _ = child.kill(); return None; }
        std::thread::sleep(Duration::from_millis(50));
    };
    let mut text = String::new();
    std::io::Read::read_to_string(&mut child.stdout.take()?, &mut text).ok()?;
    let version = text.lines().next()?.split_whitespace().next()?.trim_start_matches('v').to_owned();
    (status.success() && !version.is_empty()).then_some(version)
}

// Same places as the Deck's chat.rs find_claude: PATH, then the native installer's folder; the npm shim covers a PATH this process predates.
fn claude_cli() -> Option<PathBuf> {
    find_cli("claude").or_else(|| {
        let native = PathBuf::from(std::env::var_os("USERPROFILE")?).join(r".local\bin\claude.exe");
        let npm = PathBuf::from(std::env::var_os("APPDATA")?).join(r"npm\claude.cmd");
        [native, npm].into_iter().find(|path| path.is_file())
    })
}

fn store_dir(home: &Path) -> PathBuf {
    compat::deck_dir(home).join("store")
}

// Plugin id -> installed version in the Deck's store (what the Deck's plugin store installs into).
fn store_plugins(home: &Path) -> Value {
    let installed = read_json(&store_dir(home).join("plugins/installed_plugins.json")).unwrap_or_else(|| json!({}));
    let plugins = installed["plugins"].as_object().into_iter().flatten().filter(|(id, entries)| {
        !compat::is_plugin_id(id) && entries.as_array().is_some_and(|list| !list.is_empty())
    });
    let mut versions = serde_json::Map::from_iter(plugins.map(|(id, entries)| (id.clone(), entries[0]["version"].clone())));
    if let Some((_, entry, _)) = compat::resolve_plugin(&store_dir(home), &installed) {
        versions.insert("frugal".into(), entry["version"].clone());
    }
    Value::Object(versions)
}

// What is already on this PC, with versions: null when missing.
fn components(home: Option<&Path>) -> Value {
    let node = find_cli("node").zip(find_cli("npm")).and_then(|(node, _)| version_of(&node));
    json!({
        "claude": claude_cli().and_then(|claude| version_of(&claude)),
        "node": node,
        "webview": tauri::webview_version().ok(),
        "plugins": home.map(store_plugins).unwrap_or_else(|| json!({})),
    })
}

// Anthropic's official plugins: plugin id, marketplace name, and marketplace source.
fn plugin_source(id: &str) -> Option<(String, &'static str, &'static str)> {
    match id {
        "frontend-design" | "code-review" | "commit-commands" | "security-guidance" => Some((format!("{id}@claude-plugins-official"), "claude-plugins-official", "anthropics/claude-plugins-official")),
        _ => None,
    }
}

fn add_to_path(dir: PathBuf) {
    let mut paths: Vec<PathBuf> = std::env::var_os("PATH").map(|path| std::env::split_paths(&path).collect()).unwrap_or_default();
    if paths.contains(&dir) { return; }
    paths.insert(0, dir);
    if let Ok(path) = std::env::join_paths(paths) { std::env::set_var("PATH", path); }
}

fn install_node() -> Result<(), String> {
    if find_cli("node").is_some() && find_cli("npm").is_some() { return Ok(()); }
    let winget = find_cli("winget").ok_or_else(|| i18n::t("setup.error.no-winget", &[]))?;
    logged(Command::new(winget).args(["install", "--id", "OpenJS.NodeJS.LTS", "-e", "--silent", "--accept-package-agreements", "--accept-source-agreements"]), Duration::from_secs(900))?;
    // A running process keeps the PATH it started with, and the later steps need npm.
    if let Some(dir) = std::env::var_os("ProgramFiles") { add_to_path(PathBuf::from(dir).join("nodejs")); }
    find_cli("npm").map(|_| ()).ok_or_else(|| i18n::t("error.install-node-first", &[]))
}

fn install_claude() -> Result<(), String> {
    if claude_cli().is_some() { return Ok(()); }
    let npm = find_cli("npm").ok_or_else(|| i18n::t("error.install-node-first", &[]))?;
    logged(Command::new(npm).args(["install", "-g", "@anthropic-ai/claude-code"]), Duration::from_secs(600))?;
    if let Some(dir) = std::env::var_os("APPDATA") { add_to_path(PathBuf::from(dir).join("npm")); }
    Ok(())
}

// Installs into the Deck's store like its plugin store does: `claude plugin install` with the store as the config folder.
fn install_plugin(id: &str) -> Result<(), String> {
    let home = home()?;
    let component = if id == "frugal" { None } else { Some(plugin_source(id).ok_or_else(|| i18n::t("setup.error.unknown-component", &[]))?) };
    let installed_id = component.as_ref().map_or(id, |(plugin, _, _)| plugin.as_str());
    if store_plugins(&home).get(installed_id).is_some() { return Ok(()); }
    let claude = claude_cli().ok_or_else(|| i18n::t("error.no-claude", &[]))?;
    let store = store_dir(&home);
    std::fs::create_dir_all(&store).map_err(|error| error.to_string())?;
    let step = |args: &[&str]| logged(Command::new(&claude).args(args).env("CLAUDE_CONFIG_DIR", &store).current_dir(&home), Duration::from_secs(300));
    let known = || read_json(&store.join("plugins/known_marketplaces.json")).unwrap_or_default();
    let plugin = if let Some((plugin, market, source)) = component {
        if known().get(market).is_none() { step(&["plugin", "marketplace", "add", source])?; }
        plugin
    } else {
        if compat::marketplace(&known()).is_none() { step(&["plugin", "marketplace", "add", compat::GITHUB_MARKETPLACE])?; }
        compat::marketplace(&known()).and_then(compat::plugin_id)
            .ok_or_else(|| i18n::t("error.frugal-marketplace-missing", &[]))?.to_owned()
    };
    step(&["plugin", "install", &plugin]).map(|_| ())
}

// One piece of the Components step; the window calls these in order and shows each as a task.
#[tauri::command]
async fn install_component(id: String) -> Result<(), String> {
    tauri::async_runtime::spawn_blocking(move || match id.as_str() {
        "node" => install_node(),
        "claude" => install_claude(),
        id => install_plugin(id),
    })
    .await
    .map_err(|error| error.to_string())?
}

// Models that may train on data; frugal blocks them unless training is turned on (server.py TRAINING_MODELS).
const TRAINING_MODELS: &[&str] = &["big-pickle", "mimo", "flint", "iceman", "inkling", "nemotron"];

// Up to two free models from `opencode models opencode` as (account id, provider/model), skipping blocked ones
// and those an account already has by id or model.
fn pick_free_models(listing: &str, accounts: &[Value]) -> Vec<(String, String)> {
    let mut picked: Vec<(String, String)> = Vec::new();
    for line in listing.lines() {
        let Some(model) = line.split_whitespace().next().map(|m| m.strip_prefix("opencode/").unwrap_or(m)) else { continue };
        let lower = model.to_ascii_lowercase();
        let Some(base) = lower.strip_suffix("-free").or_else(|| lower.strip_suffix(":free")) else { continue };
        if model.starts_with('-') || model.contains('/') || TRAINING_MODELS.iter().any(|t| lower.contains(t)) { continue; }
        let slug = base.split(|c: char| !c.is_ascii_alphanumeric()).filter(|part| !part.is_empty()).collect::<Vec<_>>().join("-");
        let id = format!("oc-{slug}").chars().take(32).collect::<String>().trim_end_matches('-').to_owned();
        let full = format!("opencode/{model}");
        if slug.is_empty() || picked.iter().any(|(i, m)| *i == id || *m == full)
            || accounts.iter().any(|a| a["id"] == id.as_str() || a["model"] == full.as_str()) { continue; }
        picked.push((id, full));
        if picked.len() == 2 { break; }
    }
    picked
}

// Runs a command with its output appended to the setup's log; the last line of output is the error when it fails.
fn logged(command: &mut Command, timeout: Duration) -> Result<String, String> {
    std::fs::create_dir_all(folder()).map_err(|e| e.to_string())?;
    let log = folder().join("opencode.log");
    let file = std::fs::OpenOptions::new().create(true).append(true).open(&log).map_err(|e| e.to_string())?;
    let start_len = file.metadata().map(|m| m.len() as usize).unwrap_or(0);
    let out = file.try_clone().map_err(|e| e.to_string())?;
    let mut child = command.env("NO_COLOR", "1").stdin(Stdio::null()).stdout(out).stderr(file).creation_flags(NO_WINDOW).spawn().map_err(|e| e.to_string())?;
    let start = Instant::now();
    let status = loop {
        if let Some(status) = child.try_wait().map_err(|e| e.to_string())? { break status; }
        if start.elapsed() > timeout {
            let _ = child.kill();
            return Err(i18n::t("error.command-timed-out", &[]));
        }
        std::thread::sleep(Duration::from_millis(250));
    };
    let bytes = std::fs::read(&log).unwrap_or_default();
    let output = String::from_utf8_lossy(bytes.get(start_len..).unwrap_or_default()).into_owned();
    if status.success() { return Ok(output); }
    Err(output.lines().map(str::trim).filter(|line| !line.is_empty()).last().map(str::to_owned)
        .unwrap_or_else(|| i18n::t("account.error.command-exit", &[("code", &status.code().unwrap_or(1))])))
}

// Renames opencode.db and its -wal and -shm files that exist to <name>.bak-<stamp>; returns the database's new path.
fn move_db_aside(dir: &Path, stamp: u64) -> std::io::Result<PathBuf> {
    for name in ["opencode.db", "opencode.db-wal", "opencode.db-shm"] {
        let path = dir.join(name);
        if path.exists() { std::fs::rename(&path, dir.join(format!("{name}.bak-{stamp}")))?; }
    }
    Ok(dir.join(format!("opencode.db.bak-{stamp}")))
}

// Runs after the Deck and Import and clean, so frugal is in the store or the main account. Returns the account ids added.
#[tauri::command]
async fn install_opencode() -> Result<Value, String> {
    tauri::async_runtime::spawn_blocking(|| {
        let home = home()?;
        let frugal = [store_dir(&home), home.join(".claude")].iter().find_map(|dir| {
            let installed = read_json(&dir.join("plugins/installed_plugins.json"))?;
            compat::resolve_plugin(dir, &installed).map(|(_, _, path)| path)
        });
        let script = frugal.ok_or_else(|| i18n::t("error.install-frugal-first", &[]))?.join("accounts/server.py");
        if find_cli("opencode").is_none() {
            let npm = find_cli("npm").ok_or_else(|| i18n::t("error.install-node-first", &[]))?;
            logged(Command::new(npm).args(["install", "-g", "opencode-ai"]), Duration::from_secs(600))?;
        }
        // npm's global folder is on PATH wherever npm is; the fallback is the default one.
        let opencode = find_cli("opencode").unwrap_or_else(|| PathBuf::from(std::env::var("APPDATA").unwrap_or_default()).join(r"npm\opencode.cmd"));
        let listing = match logged(Command::new(&opencode).args(["models", "opencode"]), Duration::from_secs(120)) {
            // A database from a newer OpenCode schema breaks every command; move it aside so OpenCode starts a fresh one.
            Err(error) if error.contains("has no session table") => {
                let stamp = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map_or(0, |d| d.as_secs());
                let moved = move_db_aside(&home.join(r".local\share\opencode"), stamp).map_err(|e| e.to_string())?;
                if let Ok(mut log) = std::fs::OpenOptions::new().create(true).append(true).open(folder().join("opencode.log")) {
                    let _ = writeln!(log, "OpenCode database was moved aside to {}", moved.display());
                }
                logged(Command::new(&opencode).args(["models", "opencode"]), Duration::from_secs(120))?
            }
            result => result?,
        };
        let mut added = Vec::new();
        for (id, model) in pick_free_models(&listing, &frugal_accounts(&home)) {
            logged(Command::new("python").arg("-u").arg(&script).args(["add", "opencode", &id, &model]), Duration::from_secs(120))?;
            added.push(id);
        }
        Ok(json!({ "added": added, "accounts": frugal_accounts(&home).iter().any(|a| a["kind"] == "opencode") }))
    })
    .await
    .map_err(|error| error.to_string())?
}

fn window_title(uninstalling: bool) -> String {
    i18n::t(if uninstalling { "setup.remove.title" } else { "setup.title" }, &[])
}

#[tauri::command]
fn set_language(window: WebviewWindow, language: String) -> Result<(), String> {
    i18n::set_language(&language);
    window.set_title(&window_title(UNINSTALL_FROM.get().is_some())).map_err(|error| error.to_string())
}

// The installer's choices go in ui.json, which the Deck reads into localStorage on its first start.
#[tauri::command]
fn set_ui(key: String, value: String) -> Result<(), String> {
    match key.as_str() {
        "language" if !value.is_empty() && value.len() <= 16 && value.chars().all(|c| c.is_ascii_alphanumeric() || c == '-') => {}
        "language" => return Err(i18n::t("setup.error.unknown-language", &[])),
        "showExternal" if value == "true" || value == "false" => {}
        _ => return Err(i18n::t("setup.error.unknown-setting", &[])),
    }
    let file = ui_file(&home()?);
    let mut ui = read_json(&file).filter(Value::is_object).unwrap_or_else(|| json!({}));
    ui[&key] = json!(value);
    write_json(&file, &ui).map_err(|error| error.to_string())?;
    if key == "language" { i18n::set_language(&value); }
    Ok(())
}

// The folder picker; the chosen folder always ends in "Frugale Deck".
#[tauri::command]
async fn pick_folder(app: AppHandle) -> Option<String> {
    let picked = tauri::async_runtime::spawn_blocking(move || app.dialog().file().blocking_pick_folder()).await.ok()??;
    let path = picked.into_path().ok()?;
    let path = if path.file_name().is_some_and(|name| name == "Frugale Deck") { path } else { path.join("Frugale Deck") };
    Some(path.to_string_lossy().into_owned())
}

// NSIS reads /D= to the end of the line, unquoted, so the path must be plain.
fn valid_folder(folder: &str) -> Result<(), String> {
    if folder.len() > 240 || folder.contains('"') || folder.chars().any(char::is_control) || !Path::new(folder).is_absolute() {
        return Err(i18n::t("setup.error.invalid-folder", &[]));
    }
    Ok(())
}

#[tauri::command]
async fn install(everyone: bool, open: bool, folder: Option<String>) -> Result<(), String> {
    if let Some(folder) = &folder { valid_folder(folder)?; }
    tauri::async_runtime::spawn_blocking(move || {
        // The Deck under its old name goes first: its shortcuts, registry entry and program folder, never its data.
        let old = old_installed();
        remove_old_install()?;
        let nsis = write_nsis().map_err(|error| error.to_string())?;
        // An existing install keeps its mode and folder (the replaced one keeps its mode); /R opens the Deck as the user once it is in place.
        let mode = match (&old, installed().is_some()) {
            (_, true) => "",
            (Some(old), false) => if old["mode"] == "machine" { " /AllUsers" } else { " /CurrentUser" },
            (None, false) => if everyone { " /AllUsers" } else { " /CurrentUser" },
        };
        // /SETUP= lets installer.nsh copy this exe beside the Deck as its uninstaller.
        let setup = std::env::current_exe().map(|exe| format!(" /SETUP=\"{}\"", exe.display())).unwrap_or_default();
        // /D= must come last and unquoted; an existing install keeps its folder.
        let target = folder.filter(|_| installed().is_none()).map(|folder| format!(" /D={folder}")).unwrap_or_default();
        let result = run(&nsis, &format!("/S{mode}{}{setup}{target}", if open { " /R" } else { "" }));
        let _ = std::fs::remove_file(&nsis);
        match result {
            Ok(0) => Ok(()),
            Ok(code) => Err(i18n::t("setup.error.installer-exit", &[("code", &code)])),
            Err(error) if error.code().0 == CANCELLED => Err(i18n::t("error.administrator-permission-not-granted", &[])),
            Err(error) => Err(error.message()),
        }
    })
    .await
    .map_err(|error| error.to_string())?
}

fn free_name(dir: &Path) -> PathBuf {
    let mut file = dir.join("Frugale Deck backup.zip");
    for n in 2.. {
        if !file.exists() { break; }
        file = dir.join(format!("Frugale Deck backup ({n}).zip"));
    }
    file
}

// The backup's paths, relative to home: the Deck's folder (index, archive, settings) and the sessions to delete.
// Projects and Sessions in that folder are the user's: the uninstall keeps them, so the backup leaves them out.
fn backup_list(home: &Path, doomed: &[PathBuf]) -> Vec<String> {
    let deck_dir = compat::deck_dir(home);
    let data = entries(&deck_dir)
        .filter(|path| !path.file_name().is_some_and(|name| name.eq_ignore_ascii_case("Projects") || name.eq_ignore_ascii_case("Sessions")));
    data.chain(doomed.iter().filter(|path| !path.starts_with(&deck_dir)).cloned())
        .filter_map(|path| path.strip_prefix(home).ok().map(|path| path.to_string_lossy().into_owned()))
        .collect()
}

// Order: close the Deck, back up, remove the program, then the data. A failed backup or a refused administrator
// prompt stops before anything is deleted.
#[tauri::command(rename = "uninstall")]
async fn uninstall_command(app: AppHandle, deck: bool, claude: bool, groups: bool, settings: bool, backup: bool, restore: Option<bool>) -> Result<Value, String> {
    uninstall(app, deck, claude, groups, settings, backup, restore.unwrap_or(false)).await
}

async fn uninstall(app: AppHandle, deck: bool, claude: bool, groups: bool, settings: bool, backup: bool, restore: bool) -> Result<Value, String> {
    tauri::async_runtime::spawn_blocking(move || {
        let home = home()?;
        let step = |name: &str| { let _ = app.emit("step", name); };

        step("close");
        for exe in [EXE, OLD_EXE] { let _ = Command::new(system32("taskkill.exe")).args(["/F", "/T", "/IM", exe]).creation_flags(NO_WINDOW).status(); }
        std::thread::sleep(Duration::from_millis(500));

        // The sessions to delete, as they are now: the backup below must hold the current configuration, not a restored one.
        let to_delete = |home: &Path| -> Vec<PathBuf> {
            let ids = deck_ids(home);
            sessions(home).into_iter().filter(|(id, _)| if ids.contains(id) { deck } else { claude }).flat_map(|(_, paths)| paths).collect()
        };
        let mut doomed = to_delete(&home);

        let mut saved = None;
        if backup {
            step("backup");
            let dir = documents().unwrap_or_else(|| home.clone());
            let zip = free_name(&dir);
            let list = backup_list(&home, &doomed);
            if !list.is_empty() {
                std::fs::create_dir_all(folder()).map_err(|e| e.to_string())?;
                let list_file = folder().join("backup-list.txt");
                create_zip(&home, &zip, &list_file, &list)?;
                saved = Some(zip.to_string_lossy().into_owned());
            }
        }

        if let Some(dir) = UNINSTALL_FROM.get() {
            step("program");
            let deck_exe = dir.join(EXE);
            match run(&dir.join("uninstall.exe"), "/S") {
                Ok(_) => {}
                Err(error) if error.code().0 == CANCELLED => return Err(i18n::t("setup.error.uninstall-permission-denied", &[])),
                Err(error) => return Err(i18n::t("setup.error.program-removal", &[("error", &error.message())])),
            }
            // uninstall.exe hands over to a copy of itself and exits at once, so wait for the Deck to be gone.
            let start = Instant::now();
            while deck_exe.exists() {
                if start.elapsed() > Duration::from_secs(120) {
                    return Err(i18n::t("setup.error.program-removal-timeout", &[]));
                }
                std::thread::sleep(Duration::from_millis(250));
            }
        }

        // Last before the data goes: the backup is saved and the program is removed, so nothing that can stop the uninstall is left.
        // A failure here is reported with the rest, since the program is already gone and running this again could not finish it.
        let mut errors = Vec::new();
        if restore {
            step("restore");
            match restore_config() {
                // Restoring can bring back sessions Import and clean had removed; the ones picked for deletion still go.
                Ok(()) => doomed = to_delete(&home),
                Err(error) => errors.push(error),
            }
        }

        step("data");
        for path in &doomed { remove(path, &mut errors); }
        // Project folders left empty go too; a project's memory/ or other files keep it.
        for dir in claude_dirs(&home) {
            for project in entries(&dir.join("projects")) { let _ = std::fs::remove_dir(project); }
        }
        if groups { for path in index_files(&home) { remove(&path, &mut errors); } }
        if settings { for path in settings_paths(&home) { remove(&path, &mut errors); } }
        if deck && claude { remove(&compat::deck_dir(&home).join("archive"), &mut errors); }
        for name in compat::DECK_DIRS { let _ = std::fs::remove_dir(compat::under(&home, name)); }
        let _ = std::fs::remove_dir(home.join(".frugale"));

        step("done");
        Ok(json!({ "backup": saved, "errors": errors }))
    })
    .await
    .map_err(|error| error.to_string())?
}

#[tauri::command]
fn reveal(path: String) {
    let _ = Command::new("explorer.exe").raw_arg(format!("/select,\"{path}\"")).spawn();
}

#[tauri::command]
fn quit(app: AppHandle) {
    app.exit(0);
}

fn main() {
    let args: Vec<String> = std::env::args().collect();
    let uninstalling = args.iter().any(|arg| arg == "--uninstall");
    if uninstalling {
        match args.iter().position(|arg| arg == "--from").and_then(|i| args.get(i + 1)) {
            Some(dir) => { let _ = UNINSTALL_FROM.set(PathBuf::from(dir)); }
            // Started from the install folder: run from a copy in %TEMP%, so uninstall.exe can remove that folder.
            None => {
                if let Some(dir) = std::env::current_exe().ok().and_then(|exe| exe.parent().map(Path::to_path_buf)) {
                    let copy = folder().join("Frugale Deck Uninstall.exe");
                    let copied = std::fs::create_dir_all(folder()).and_then(|_| std::fs::copy(std::env::current_exe().unwrap(), &copy));
                    if copied.is_ok() && Command::new(&copy).arg("--uninstall").arg("--from").arg(&dir).spawn().is_ok() {
                        return;
                    }
                    let _ = UNINSTALL_FROM.set(dir);
                }
            }
        }
    }
    // Without WebView2 this window cannot draw, so the plain installer or uninstaller runs (the installer installs WebView2 first).
    if tauri::webview_version().is_err() {
        if let Some(dir) = UNINSTALL_FROM.get() {
            let _ = run(&dir.join("uninstall.exe"), "");
        } else if let Ok(nsis) = write_nsis() {
            let _ = run(&nsis, "");
        }
        return;
    }
    tauri::Builder::default()
        .plugin(tauri_plugin_dialog::init())
        .setup(move |app| {
            WebviewWindowBuilder::new(app, "setup", WebviewUrl::default())
                .title(window_title(uninstalling))
                .inner_size(920.0, 640.0)
                .resizable(false)
                .maximizable(false)
                .decorations(false)
                .center()
                .background_color(Color(0x14, 0x17, 0x1b, 0xff))
                .data_directory(folder().join("webview"))
                .build()?;
            Ok(())
        })
        .invoke_handler(tauri::generate_handler![info, consolidation::inventory, consolidation::consolidate, consolidation::restore, set_language, set_ui, pick_folder, install, install_component, install_opencode, uninstall_command, reveal, quit])
        .run(tauri::generate_context!())
        .expect("Frugale Deck Setup failed to start");
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn picks_free_unblocked_models() {
        let listing = "opencode/big-pickle-free\nopencode/gpt-5-nano\nopencode/mimo-v2-free\nopencode/glm-5.3-flash-free\n\nopencode/beam-free\nopencode/qwen:free\n";
        let accounts = [json!({ "id": "oc-glm-5-3-flash", "kind": "opencode" })];
        assert_eq!(pick_free_models(listing, &accounts), [
            ("oc-beam".to_owned(), "opencode/beam-free".to_owned()),
            ("oc-qwen".to_owned(), "opencode/qwen:free".to_owned()),
        ]);
        let accounts = [json!({ "id": "oc-glm-5.3-flash", "model": "opencode/glm-5.3-flash-free" }), json!({ "id": "oc-beam" })];
        assert_eq!(pick_free_models(listing, &accounts), [("oc-qwen".to_owned(), "opencode/qwen:free".to_owned())]);
        assert_eq!(pick_free_models("glm-5.3-flash-free\nError: unexpected\n", &[]), [("oc-glm-5-3-flash".to_owned(), "opencode/glm-5.3-flash-free".to_owned())]);
    }

    #[test]
    fn backup_leaves_the_user_folders_out() {
        let home = std::env::temp_dir().join(format!("frugale-setup-backup-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&home);
        for file in [".frugale/deck/deck.db", ".frugale/deck/store/a", ".frugale/deck/Projects/x/code", ".frugale/deck/Sessions/note", ".claude/projects/p/s.jsonl"] {
            let path = compat::under(&home, file);
            std::fs::create_dir_all(path.parent().unwrap()).unwrap();
            std::fs::write(path, "x").unwrap();
        }
        let list = backup_list(&home, &[compat::under(&home, ".claude/projects/p/s.jsonl")]);
        let zip = home.join("backup.zip");
        create_zip(&home, &zip, &home.join("list.txt"), &list).unwrap();
        let output = Command::new(system32("tar.exe")).arg("-tf").arg(&zip).output().unwrap();
        let names = String::from_utf8_lossy(&output.stdout).replace('\\', "/");
        for kept in ["deck.db", "store/a", "s.jsonl"] { assert!(names.contains(kept), "{kept}: {names}"); }
        for left in ["Projects/x", "Sessions"] { assert!(!names.contains(left), "{left}: {names}"); }
        std::fs::remove_dir_all(&home).unwrap();
    }

    #[test]
    fn moves_db_aside() {
        let dir = std::env::temp_dir().join(format!("frugal-setup-db-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(dir.join("opencode.db"), "db").unwrap();
        std::fs::write(dir.join("opencode.db-wal"), "wal").unwrap();
        assert_eq!(move_db_aside(&dir, 42).unwrap(), dir.join("opencode.db.bak-42"));
        let mut names: Vec<_> = std::fs::read_dir(&dir).unwrap().map(|e| e.unwrap().file_name().into_string().unwrap()).collect();
        names.sort();
        assert_eq!(names, ["opencode.db-wal.bak-42", "opencode.db.bak-42"]);
        std::fs::remove_dir_all(&dir).unwrap();
    }
}
