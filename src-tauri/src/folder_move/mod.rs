//! Native project-folder move primitives shared by validation, planning and undo.

pub(crate) mod apps;
pub(crate) mod backup;
mod config;
pub(crate) mod filesystem;
pub(crate) mod git;
pub(crate) mod registry;
pub(crate) mod restart;
mod scan;
pub(crate) mod sessions;
mod sql;
mod xml;

#[cfg(test)]
mod tests;

use anyhow::{bail, Result};
use std::fs;
use std::io;
use std::path::{Component, Path, PathBuf};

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
        let deck = data_path(&self.home, &["Frugale Deck", "Frugal Deck"]);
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

fn path_key(path: &Path) -> String {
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
fn relative<'a>(path: &'a Path, base: &Path) -> Option<&'a Path> {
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

fn excluded(path: &Path, home: &Path) -> bool {
    let parts = relative(path, home);
    let mut names = parts
        .unwrap_or(path)
        .components()
        .map(|c| c.as_os_str().to_string_lossy().to_lowercase());
    if parts.is_some()
        && names
            .clone()
            .next()
            .is_some_and(|n| n.starts_with(".claude") || n.starts_with(".frugal"))
    {
        return true;
    }
    if parts.is_none() {
        names.next();
        // Windows splits the drive/UNC prefix and its root into two components.
        if cfg!(windows) {
            names.next();
        }
    }
    names.any(|name| {
        name.starts_with("program files")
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
                    | "temp"
                    | "tmp"
                    | ".scratchpad"
                    | "scratchpad"
                    | "scratchpads"
            )
    })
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
    if lexists(&target) {
        bail!("target already exists: {}", target.display());
    }
    if relative(&target, &source).is_some() {
        bail!("target is inside the source: {}", target.display());
    }
    if link {
        bail!("source is a junction or symlink: {}", source.display());
    }
    if !source.is_dir()
        || excluded(&source, &locations.home)
        || relative(&locations.home, &source).is_some()
    {
        let inside = relative(&source, &locations.home);
        let parts = inside
            .unwrap_or(&source)
            .components()
            .skip(if inside.is_some() { 0 } else { 1 });
        if parts.into_iter().any(|p| {
            matches!(
                p.as_os_str().to_string_lossy().to_lowercase().as_str(),
                "appdata" | "temp" | "tmp"
            )
        }) || relative(&source, &resolve(&std::env::temp_dir())?).is_some()
        {
            bail!("Folders inside AppData or Temp can't be moved");
        }
        bail!("cannot move this directory: {}", source.display());
    }
    Ok((source, target))
}

pub(crate) fn prepare_folder(
    source: &Path,
    target: &Path,
    cwd: &Path,
    dry_run: bool,
) -> Result<filesystem::FolderPlan> {
    let mut blockers = Vec::new();
    if relative(&resolve(cwd)?, source).is_some() {
        blockers.push(format!(
            "current directory is inside the source: {}",
            source.display()
        ));
    }
    let entries = filesystem::tree(source, dry_run.then_some(&mut blockers))?;
    let links = filesystem::link_targets(source, target, &entries, &mut blockers);
    let mut cross_drive = false;
    if dry_run {
        if let Err(error) = filesystem::check_windows_locks(source, &entries) {
            blockers.push(one_line(error));
        }
        if let Some(parent) = target.ancestors().skip(1).find(|p| p.exists()) {
            match filesystem::different_volume(source, parent) {
                Ok(different) => cross_drive = different,
                Err(error) => blockers.push(one_line(format!(
                    "cannot inspect destination filesystem: {error}"
                ))),
            }
        }
    } else {
        if let Some(message) = blockers.first() {
            bail!("{message}");
        }
        filesystem::check_windows_locks(source, &entries)?;
    }
    Ok(filesystem::FolderPlan {
        entries,
        links,
        blockers,
        cross_drive,
    })
}
