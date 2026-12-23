use super::filesystem::atomic_write;
use super::{
    lexists, missing, one_line, path_key, plain, relative, relocated, resolve, GroupFolders,
    Locations,
};
use anyhow::{bail, ensure, Result};
use rusqlite::{Connection, OpenFlags};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use std::collections::{BTreeMap, BTreeSet};
use std::fs::{self, File, OpenOptions};
use std::io::{self, Write};
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

#[derive(Serialize, Deserialize)]
pub(crate) struct State {
    pub root: PathBuf,
    pub projects: Vec<Value>,
}

pub(crate) fn backup_root(locations: &Locations) -> Result<PathBuf> {
    let base = locations.plugin();
    let backups = base.join("move-backups");
    for folder in [&base, &backups] {
        if lexists(folder) && !plain(folder, &locations.home, true)? {
            bail!("unsafe backup directory: {}", folder.display());
        }
    }
    let index = locations.index();
    for file in [&index, &index.with_extension("lock")] {
        if lexists(file) && !plain(file, &locations.home, false)? {
            bail!("unsafe projects index file: {}", file.display());
        }
    }
    Ok(backups)
}

// Python's msvcrt.locking takes one byte from offset zero. POSIX uses flock.
pub(crate) fn lock_state(locations: &Locations, timeout: Duration) -> Result<File> {
    backup_root(locations)?;
    let path = locations.index().with_extension("lock");
    fs::create_dir_all(path.parent().unwrap())?;
    let file = OpenOptions::new()
        .read(true)
        .write(true)
        .create(true)
        .truncate(false)
        .open(path)?;
    let start = Instant::now();
    loop {
        #[cfg(windows)]
        let result = {
            use std::os::windows::io::AsRawHandle;
            use windows::Win32::{Foundation::HANDLE, Storage::FileSystem::LockFile};
            unsafe { LockFile(HANDLE(file.as_raw_handle()), 0, 0, 1, 0) }
                .map_err(|e| io::Error::from_raw_os_error(e.code().0 & 0xffff))
        };
        #[cfg(unix)]
        let result = file.try_lock().map_err(io::Error::from);
        match result {
            Ok(()) => return Ok(file),
            Err(error)
                if (error.kind() == io::ErrorKind::WouldBlock
                    || error.raw_os_error() == Some(33))
                    && start.elapsed() < timeout =>
            {
                std::thread::sleep(Duration::from_millis(10))
            }
            Err(error) => return Err(error.into()),
        }
    }
}

pub(crate) fn read_state(locations: &Locations) -> Result<State> {
    let empty = || State {
        root: locations.default_root(),
        projects: Vec::new(),
    };
    let raw = match fs::read_to_string(locations.index()) {
        Err(error) if missing(&error) => return Ok(empty()),
        other => other?,
    };
    let value: Value = serde_json::from_str(&raw)?;
    let data = value
        .as_object()
        .ok_or_else(|| anyhow::anyhow!("invalid projects state"))?;
    let root = match data.get("root") {
        None | Some(Value::Null) => locations.default_root(),
        Some(Value::String(root)) if root.is_empty() => locations.default_root(),
        Some(Value::String(root)) => {
            ensure!(
                Path::new(root).is_absolute(),
                "projects root must be absolute"
            );
            PathBuf::from(root)
        }
        _ => bail!("invalid projects state"),
    };
    let projects = match data.get("projects") {
        None => Vec::new(),
        Some(Value::Array(rows))
            if rows.iter().all(|row| {
                row["name"].is_string()
                    && row_path(row).is_some_and(Path::is_absolute)
                    && row["last_used"].is_number()
                    && matches!(
                        row["source"].as_str(),
                        Some("hook" | "scan" | "created" | "moved")
                    )
            }) =>
        {
            rows.clone()
        }
        _ => bail!("invalid projects list"),
    };
    Ok(State { root, projects })
}

fn row_path(row: &Value) -> Option<&Path> {
    row["path"].as_str().map(Path::new)
}

fn affected(row: &Value, source: &Path, target: &Path) -> bool {
    row_path(row)
        .is_some_and(|path| relative(path, source).is_some() || relative(path, target).is_some())
}

pub(crate) fn indexed_rows(data: &State, source: &Path, target: &Path) -> Vec<(usize, Value)> {
    data.projects
        .iter()
        .enumerate()
        .filter(|(_, row)| affected(row, source, target))
        .map(|(i, row)| (i, row.clone()))
        .collect()
}

pub(crate) fn save_state(locations: &Locations, data: &State) -> Result<()> {
    atomic_write(&locations.index(), &serde_json::to_vec_pretty(data)?, None)
}

/// Where the projects root is after moving `source` to `target`; None when the move leaves it alone.
pub(crate) fn moved_root(root: &Path, source: &Path, target: &Path) -> Option<PathBuf> {
    let inside = |path: &PathBuf| relative(path, source).is_some();
    // `source` is resolved, the stored root may reach it through a junction.
    Some(root.to_owned())
        .filter(inside)
        .or_else(|| resolve(root).ok().filter(inside))
        .map(|root| relocated(&root, source, target))
}

// Hold lock_state across the read, snapshot and registry update.
pub(crate) fn update_registry(
    locations: &Locations,
    mut data: State,
    source: &Path,
    target: &Path,
) -> Result<()> {
    let mut rows = serde_json::Map::new();
    for row in data.projects {
        rows.insert(path_key(row_path(&row).unwrap()), row);
    }
    for key in rows.keys().cloned().collect::<Vec<_>>() {
        if let Some(row) = rows.get(&key) {
            let path = row_path(row).unwrap();
            if relative(path, source).is_none() {
                continue;
            }
            let new = relocated(path, source, target);
            let mut row = rows.shift_remove(&key).unwrap();
            row["path"] = json!(new);
            rows.insert(path_key(&new), row);
        }
    }
    let root = moved_root(&data.root, source, target);
    // The projects root itself is not a project.
    if !root
        .as_ref()
        .is_some_and(|root| path_key(root) == path_key(target))
    {
        rows.insert(
            path_key(target),
            json!({
                "name": target.file_name().unwrap_or_default().to_string_lossy(), "path": target,
                "last_used": SystemTime::now().duration_since(UNIX_EPOCH)?.as_secs(), "source": "moved",
            }),
        );
    }
    if let Some(root) = root {
        data.root = root;
    }
    data.projects = rows.into_values().collect();
    save_state(locations, &data)
}

pub(crate) fn restore_index(
    locations: &Locations,
    source: &Path,
    target: &Path,
    rows: &[(usize, Value)],
    root: Option<&(PathBuf, PathBuf)>,
) -> Result<()> {
    let mut state = read_state(locations)?;
    // A root changed since the move wrote it stays as it is.
    if let Some((before, written)) = root {
        if path_key(&state.root) == path_key(written) {
            state.root = before.clone();
        }
    }
    state.projects.retain(|row| !affected(row, source, target));
    for (i, row) in rows {
        state
            .projects
            .insert((*i).min(state.projects.len()), row.clone());
    }
    save_state(locations, &state)
}

fn utc_parts() -> Result<(String, String, u32)> {
    let epoch = SystemTime::now().duration_since(UNIX_EPOCH)?;
    #[cfg(windows)]
    let (date, time) = {
        use windows::Win32::{
            Foundation::{FILETIME, SYSTEMTIME},
            System::Time::FileTimeToSystemTime,
        };
        let ticks = u64::try_from(epoch.as_nanos() / 100)? + 116_444_736_000_000_000;
        let filetime = FILETIME {
            dwLowDateTime: ticks as u32,
            dwHighDateTime: (ticks >> 32) as u32,
        };
        let mut utc = SYSTEMTIME::default();
        unsafe {
            FileTimeToSystemTime(&filetime, &mut utc)?;
        }
        (
            format!("{:04}-{:02}-{:02}", utc.wYear, utc.wMonth, utc.wDay),
            format!("{:02}:{:02}:{:02}", utc.wHour, utc.wMinute, utc.wSecond),
        )
    };
    #[cfg(unix)]
    let (date, time) = rusqlite::Connection::open_in_memory()?.query_row(
        "SELECT date(?1, 'unixepoch'), time(?1, 'unixepoch')",
        [epoch.as_secs()],
        |r| Ok((r.get(0)?, r.get(1)?)),
    )?;
    Ok((date, time, epoch.subsec_micros()))
}

pub(crate) fn timestamp() -> Result<String> {
    let (date, time, micros) = utc_parts()?;
    Ok(format!(
        "{}T{}{micros:06}Z",
        date.replace('-', ""),
        time.replace(':', "")
    ))
}

pub(crate) fn log_move(locations: &Locations, source: &Path, target: &Path) -> Option<String> {
    let deck = locations.deck();
    if !deck.is_dir() {
        return None;
    }
    let result = (|| -> Result<()> {
        let (date, time, micros) = utc_parts()?;
        let fraction = if micros == 0 {
            String::new()
        } else {
            format!(".{micros:06}")
        };
        let line = format!(
            "{{\"from\": {}, \"to\": {}, \"at\": \"{date}T{time}{fraction}+00:00\"}}\n",
            serde_json::to_string(source)?,
            serde_json::to_string(target)?
        );
        OpenOptions::new()
            .append(true)
            .create(true)
            .open(deck.join("moves.jsonl"))?
            .write_all(line.as_bytes())?;
        Ok(())
    })();
    result
        .err()
        .map(|e| one_line(format!("could not record the move for Frugale Deck: {e}")))
}

pub(super) struct GroupFolder {
    pub name: String,
    pub source: Option<PathBuf>,
    pub target: PathBuf,
}

fn group_component(name: &str) -> Result<&Path> {
    let stem = name
        .split('.')
        .next()
        .unwrap_or_default()
        .to_ascii_uppercase();
    let device = matches!(stem.as_str(), "CON" | "PRN" | "AUX" | "NUL")
        || stem
            .strip_prefix("COM")
            .or_else(|| stem.strip_prefix("LPT"))
            .is_some_and(|n| {
                matches!(
                    n,
                    "1" | "2"
                        | "3"
                        | "4"
                        | "5"
                        | "6"
                        | "7"
                        | "8"
                        | "9"
                        | "\u{b9}"
                        | "\u{b2}"
                        | "\u{b3}"
                )
            });
    ensure!(
        !name.is_empty()
            && !name.ends_with(['.', ' '])
            && !device
            && !name
                .chars()
                .any(|c| c.is_control() || r#"<>:"/\|?*"#.contains(c)),
        "invalid group folder name: {name}"
    );
    Ok(Path::new(name))
}

pub(super) fn plan_groups(
    locations: &Locations,
    request: Option<&GroupFolders>,
    target: &Path,
) -> Result<Vec<GroupFolder>> {
    let Some(request) = request.filter(|request| !request.groups.is_empty()) else {
        return Ok(Vec::new());
    };
    let path = locations.deck().join("deck.db");
    ensure!(
        plain(&path, &locations.home, false)?,
        "group index is missing or unsafe"
    );
    let mut db = Connection::open_with_flags(path, OpenFlags::SQLITE_OPEN_READ_ONLY)?;
    let db = db.transaction()?;
    let pairs = |sql: &str| -> Result<BTreeMap<String, String>> {
        let mut stmt = db.prepare(sql)?;
        let rows = stmt.query_map([], |row| {
            Ok((row.get::<_, String>(0)?.to_ascii_lowercase(), row.get(1)?))
        })?;
        Ok(rows.collect::<rusqlite::Result<_>>()?)
    };
    let parents = pairs("SELECT name, parent FROM group_parent")?;
    let workspaces = pairs("SELECT name, workspace FROM group_workspace")?;
    let explicit =
        pairs("SELECT name, folder FROM project_meta WHERE kind = 'group' AND folder <> ''")?;
    let selected: BTreeSet<_> = request
        .groups
        .iter()
        .map(|name| name.to_ascii_lowercase())
        .collect();
    ensure!(
        selected.len() == request.groups.len(),
        "duplicate group selection"
    );
    let mut result = Vec::new();
    for name in &request.groups {
        let mut chain = vec![name];
        let mut seen = BTreeSet::new();
        let mut workspace = None;
        let mut key = name.to_ascii_lowercase();
        loop {
            ensure!(
                seen.insert(key.clone()),
                "cyclic group hierarchy for {name}"
            );
            ensure!(
                !explicit.contains_key(&key),
                "group already inherits a separate folder: {name}"
            );
            workspace = workspace.or_else(|| workspaces.get(&key));
            let Some(parent) = parents.get(&key) else {
                break;
            };
            chain.push(parent);
            key = parent.to_ascii_lowercase();
        }
        ensure!(
            workspace.is_some_and(|workspace| workspace.eq_ignore_ascii_case(&request.workspace)),
            "group is not in workspace {}: {name}",
            request.workspace
        );
        let mut inherited = target.to_owned();
        let mut old = PathBuf::new();
        for group in chain.into_iter().rev() {
            let own = selected.contains(&group.to_ascii_lowercase());
            if request.move_files || own {
                let component = group_component(group)?;
                if request.move_files {
                    old.push(component);
                }
                if own {
                    inherited.push(component);
                }
            }
        }
        result.push(GroupFolder {
            name: name.clone(),
            source: request.move_files.then_some(old),
            target: inherited,
        });
    }
    Ok(result)
}
