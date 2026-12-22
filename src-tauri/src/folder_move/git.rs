use super::filesystem::Scratch;
use super::{absolute, lexists, one_line, path_key, plain, relative, relocated};
use anyhow::{bail, ensure, Result};
use std::collections::BTreeSet;
use std::ffi::OsStr;
use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::time::Duration;

fn run(command: &mut Command) -> Result<Vec<u8>> {
    crate::accounts::run(command, Duration::from_secs(10))
        .map_err(|error| anyhow::anyhow!("{error}"))
}

pub(super) fn is_repo(path: &Path) -> bool {
    lexists(&path.join(".git"))
        || ["HEAD", "objects", "refs"]
            .iter()
            .all(|name| path.join(name).exists())
}

fn worktree(
    path: &Path,
    action: &str,
    args: impl IntoIterator<Item = impl AsRef<OsStr>>,
) -> Result<Vec<u8>> {
    run(Command::new("git")
        .arg("-C")
        .arg(path)
        .args(["worktree", action])
        .args(args))
    .map_err(|error| {
        anyhow::anyhow!(
            "cannot {action} Git worktrees at {}: {}",
            path.display(),
            one_line(error)
        )
    })
}

pub(crate) struct Worktrees {
    pub repo: PathBuf,
    pub paths: Vec<PathBuf>,
}

impl Worktrees {
    pub(crate) fn discover(source: &Path, home: &Path, blockers: &mut Vec<String>) -> Result<Self> {
        if !is_repo(source) {
            return Ok(Self {
                repo: source.to_owned(),
                paths: Vec::new(),
            });
        }
        let listing = worktree(source, "list", ["--porcelain", "-z"])?;
        let mut paths = listing
            .split(|b| *b == 0)
            .filter_map(|line| line.strip_prefix(b"worktree "))
            .map(|path| absolute(Path::new(&*String::from_utf8_lossy(path)), home));
        let repo = paths
            .next()
            .ok_or_else(|| anyhow::anyhow!("Git worktree list is empty"))??;
        let mut linked = Vec::new();
        for path in paths {
            let path = path?;
            let inside = relative(&path, source).is_some();
            if relative(&repo, source).is_none() && !inside {
                continue;
            }
            let base = if inside {
                source
            } else {
                path.parent().unwrap_or(&path)
            };
            if plain(&path.join(".git"), base, false)? {
                linked.push(path);
            } else {
                blockers.push(format!(
                    "cannot repair Git worktree at {}: .git file is missing or linked",
                    path.display()
                ));
            }
        }
        Ok(Self {
            repo,
            paths: linked,
        })
    }

    pub(crate) fn relocated(&self, source: &Path, target: &Path) -> Self {
        Self {
            repo: relocated(&self.repo, source, target),
            paths: self
                .paths
                .iter()
                .map(|path| relocated(path, source, target))
                .collect(),
        }
    }

    pub(super) fn refs(&self, home: &Path) -> Result<BTreeSet<PathBuf>> {
        let mut files = BTreeSet::new();
        let git = self.repo.join(".git");
        let base = if git.is_dir() { &git } else { &self.repo };
        for path in &self.paths {
            let pointer = path.join(".git");
            ensure!(
                plain(&pointer, path, false)?,
                "invalid Git worktree pointer: {}",
                pointer.display()
            );
            let text = fs::read_to_string(&pointer)?;
            let Some(dir) = text.trim().strip_prefix("gitdir: ") else {
                bail!("invalid Git worktree pointer: {}", pointer.display());
            };
            let admin = absolute(&path.join(dir), home)?;
            let gitdir = admin.join("gitdir");
            ensure!(
                relative(&admin, &base.join("worktrees")).is_some() && plain(&gitdir, base, false)?,
                "invalid Git worktree metadata: {}",
                admin.display()
            );
            files.extend([pointer, gitdir]);
        }
        Ok(files)
    }

    pub(crate) fn repair(&self) -> Result<()> {
        repair_worktrees(&self.repo, &self.paths)
    }
}

pub(super) fn repair_worktrees(repo: &Path, paths: &[PathBuf]) -> Result<()> {
    if !paths.is_empty() {
        worktree(repo, "repair", paths)?;
    }
    Ok(())
}

fn entries(file: &Path) -> Result<Vec<String>> {
    let raw = run(Command::new("git")
        .args(["config", "--file"])
        .arg(file)
        .args(["--null", "--list"]))
    .map_err(|error| anyhow::anyhow!("cannot read safe.directory: {}", one_line(error)))?;
    Ok(std::str::from_utf8(&raw)?
        .split('\0')
        .filter_map(|entry| entry.strip_prefix("safe.directory\n"))
        .map(str::to_owned)
        .collect())
}

fn comment_start(value: &str) -> usize {
    let (mut quoted, mut escaped) = (false, false);
    for (i, ch) in value.char_indices() {
        if escaped {
            escaped = false;
        } else if ch == '\\' {
            escaped = true;
        } else if ch == '"' {
            quoted = !quoted;
        } else if !quoted && matches!(ch, '#' | ';') {
            return value[..i].trim_end_matches([' ', '\t']).len();
        }
    }
    value.len()
}

pub(super) fn move_config(
    path: &Path,
    raw: &[u8],
    rewrite: impl Fn(&str) -> String,
    target: &Path,
    add_safe: bool,
) -> Result<(Vec<u8>, usize, Option<String>)> {
    let values = if path.is_file() {
        entries(path)?
    } else {
        Vec::new()
    };
    let changed: Vec<_> = values.iter().map(|value| rewrite(value)).collect();
    let mut count = values.iter().zip(&changed).filter(|(a, b)| a != b).count();
    if count == 0 && !add_safe {
        return Ok((raw.to_vec(), 0, None));
    }
    let temp = Scratch::new(&std::env::temp_dir(), "frugale-git-")?;
    let candidate = temp.0.join("gitconfig");
    let mut output = String::new();
    let mut safe = false;
    let mut index = 0;
    for line in std::str::from_utf8(raw)?.split_inclusive('\n') {
        let bare = line.trim_start_matches('\u{feff}').trim_start();
        if let Some((section, _)) = bare.strip_prefix('[').and_then(|s| s.split_once(']')) {
            safe = section.eq_ignore_ascii_case("safe");
        }
        if let (true, Some((key, value))) = (safe, line.split_once('=')) {
            if key
                .trim_matches([' ', '\t'])
                .eq_ignore_ascii_case("directory")
                && index < values.len()
            {
                let i = index;
                index += 1;
                if values[i] != changed[i] {
                    let leading = value.len() - value.trim_start_matches([' ', '\t']).len();
                    let value_text = value[leading..].trim_end_matches(['\r', '\n']);
                    ensure!(
                        !value_text.ends_with('\\'),
                        "multiline safe.directory entry: {}",
                        path.display()
                    );
                    output.push_str(&line[..key.len() + 1 + leading]);
                    output.push_str(&serde_json::to_string(&changed[i])?);
                    output.push_str(&value_text[comment_start(value_text)..]);
                    output.push_str(&value[leading + value_text.len()..]);
                    continue;
                }
            }
        }
        output.push_str(line);
    }
    fs::write(&candidate, &output)?;
    ensure!(
        entries(&candidate)? == changed,
        "could not safely rewrite safe.directory entries: {}",
        path.display()
    );
    let mut added = None;
    if add_safe
        && !changed
            .iter()
            .any(|value| path_key(Path::new(value)) == path_key(target))
    {
        let value = target.to_string_lossy().replace('\\', "/");
        run(Command::new("git")
            .args(["config", "--file"])
            .arg(&candidate)
            .args(["--add", "safe.directory", &value]))?;
        added = Some(value);
        count += 1;
    }
    Ok((fs::read(candidate)?, count, added))
}
