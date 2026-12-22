use super::filesystem::{linked, Signature};
use super::job::{Job, Stage};
use super::logs::{self, Log, Mention};
use super::{absolute, lexists, missing, path_key, plain, relative, resolve, Locations};
use anyhow::{ensure, Result};
use flate2::{read::MultiGzDecoder, Compression, GzBuilder};
use serde_json::Value;
use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet};
use std::fmt::Write as _;
use std::fs::{self, Metadata};
use std::io::{Read, Write as _};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, AtomicUsize, Ordering};
use std::time::SystemTime;

#[derive(Clone)]
pub(super) struct PathRewrite {
    pub(super) ignore_case: bool,
    source: String,
    target: String,
    home: String,
}

fn prefix_end(path: &str, prefix: &str, ignore_case: bool) -> Option<usize> {
    let mut chars = path.char_indices();
    for expected in prefix.chars() {
        let (_, actual) = chars.next()?;
        if cfg!(windows) {
            if !(separator(expected) && separator(actual))
                && expected.to_lowercase().ne(actual.to_lowercase())
            {
                return None;
            }
        } else if expected != actual
            && (!ignore_case || expected.to_lowercase().ne(actual.to_lowercase()))
        {
            return None;
        }
    }
    match chars.next() {
        None => Some(path.len()),
        Some((i, next)) if separator(next) => Some(i),
        _ => None,
    }
}

fn separator(c: char) -> bool {
    c == '/' || (cfg!(windows) && c == '\\')
}

impl PathRewrite {
    pub(super) fn new(source: &Path, target: &Path, home: &Path) -> Self {
        Self {
            source: spelling(source),
            target: spelling(target),
            home: spelling(home),
            ignore_case: false,
        }
    }

    fn raw(&self, value: &str) -> String {
        let (extended, mut path) =
            if cfg!(windows) && (value.starts_with("\\\\?\\") || value.starts_with("//?/")) {
                value.split_at(4)
            } else {
                ("", value)
            };
        let unc;
        if !extended.is_empty()
            && path
                .get(..4)
                .is_some_and(|p| p.eq_ignore_ascii_case("unc\\") || p.eq_ignore_ascii_case("unc/"))
        {
            unc = format!("{0}{0}{1}", &path[3..4], &path[4..]);
            path = &unc;
        }
        let original = path;
        let home_macro = ["$USER_HOME$", "~"].into_iter().find(|p| {
            path.strip_prefix(p)
                .is_some_and(|tail| tail.starts_with(['/', '\\']))
        });
        let expanded;
        if let Some(prefix) = home_macro {
            expanded = format!("{}{}", self.home, &path[prefix.len()..]);
            path = &expanded;
        }
        let Some(end) = prefix_end(path, &self.source, self.ignore_case) else {
            return value.to_owned();
        };
        let slash = original.chars().find(|c| separator(*c)).unwrap_or('/');
        let target = match home_macro.zip(prefix_end(&self.target, &self.home, false)) {
            Some((prefix, boundary)) => format!("{prefix}{}", &self.target[boundary..]),
            None => self.target.clone(),
        };
        let mut changed = if cfg!(windows) {
            target.replace(['\\', '/'], &slash.to_string())
        } else {
            target
        };
        changed.push_str(&path[end..]);
        if extended.is_empty() {
            changed
        } else if changed.starts_with("\\\\") || changed.starts_with("//") {
            format!("{extended}UNC{}", &changed[1..])
        } else {
            format!("{extended}{changed}")
        }
    }

    pub(super) fn rewrite(&self, value: &str) -> String {
        if value
            .get(..8)
            .is_some_and(|p| p.eq_ignore_ascii_case("file:///"))
        {
            let end = value.find(['?', '#']).unwrap_or(value.len());
            let body = &value[if cfg!(windows) { 8 } else { 7 }..end];
            let path = unquote(body);
            let mut changed = self.raw(&path);
            if path == changed {
                return value.to_owned();
            }
            let mut keep_colon = true;
            if cfg!(windows) {
                if path.as_bytes().first().is_some_and(u8::is_ascii_lowercase)
                    && changed.as_bytes().get(1) == Some(&b':')
                {
                    changed[..1].make_ascii_lowercase();
                }
                keep_colon = !(body.as_bytes().first().is_some_and(u8::is_ascii_alphabetic)
                    && body
                        .get(1..4)
                        .is_some_and(|p| p.eq_ignore_ascii_case("%3a")));
                changed = changed.replace('\\', "/");
            }
            let slash = if cfg!(windows) { "/" } else { "" };
            return format!(
                "{}{slash}{}{}",
                &value[..7],
                quote(&changed, keep_colon),
                &value[end..]
            );
        }
        for prefix in ["file://", "jar://"] {
            if let Some(body) = value.strip_prefix(prefix) {
                return format!("{prefix}{}", self.raw(body));
            }
        }
        self.raw(value)
    }
}

fn unquote(value: &str) -> String {
    let bytes = value.as_bytes();
    let mut output = Vec::with_capacity(bytes.len());
    let mut index = 0;
    while index < bytes.len() {
        if bytes[index] == b'%' {
            if let Some(hex) = value.get(index + 1..index + 3) {
                if hex.bytes().all(|b| b.is_ascii_hexdigit()) {
                    output.push(u8::from_str_radix(hex, 16).unwrap());
                    index += 3;
                    continue;
                }
            }
        }
        output.push(bytes[index]);
        index += 1;
    }
    String::from_utf8_lossy(&output).into_owned()
}

pub(super) fn quote(value: &str, colon: bool) -> String {
    let mut result = String::new();
    for byte in value.bytes() {
        if byte.is_ascii_alphanumeric() || b"-._~/".contains(&byte) || colon && byte == b':' {
            result.push(char::from(byte));
        } else {
            write!(result, "%{byte:02X}").unwrap();
        }
    }
    result
}

#[cfg(test)]
pub(crate) fn rewrite_cwds(
    raw: &[u8],
    source: &Path,
    target: &Path,
    home: &Path,
) -> (Vec<u8>, usize) {
    let rewrite = PathRewrite::new(source, target, home);
    translate_jsonl(raw, &rewrite, |_| {})
}

pub(super) fn ascii_json(value: &str) -> String {
    let json = serde_json::to_string(value).unwrap();
    let mut result = String::with_capacity(json.len());
    for c in json.chars() {
        if c < '\u{7f}' {
            result.push(c);
        } else {
            for code in c.encode_utf16(&mut [0; 2]) {
                write!(result, "\\u{code:04x}").unwrap();
            }
        }
    }
    result
}

fn json_strings(line: &[u8]) -> impl Iterator<Item = std::ops::Range<usize>> + '_ {
    let mut at = 0;
    std::iter::from_fn(move || {
        let start = at + line.get(at..)?.iter().position(|b| *b == b'"')?;
        at = start + 1;
        while let Some(byte) = line.get(at) {
            at += 1;
            if *byte == b'"' {
                return Some(start..at);
            }
            if *byte == b'\\' {
                at += 1;
            }
        }
        None
    })
}

/// Every `cwd` string of a log, at any depth: `record` gets each record's own, `field` gets each one
/// with the bytes that spell it. `stop` is asked every few MB.
pub(super) fn cwd_fields(
    raw: &[u8],
    stop: impl Fn() -> bool,
    mut record: impl FnMut(&str),
    mut field: impl FnMut(std::ops::Range<usize>, &str),
) {
    let (mut at, mut pause) = (0, 0);
    for line in raw.split_inclusive(|b| matches!(*b, b'\r' | b'\n')) {
        let offset = at;
        at += line.len();
        if at >= pause {
            if stop() {
                return;
            }
            pause = at + 4 * 1024 * 1024;
        }
        if !(line.windows(5).any(|part| part == b"\"cwd\"")
            || line.windows(2).any(|part| part == b"\\u"))
        {
            continue;
        }
        let Ok(value) =
            serde_json::from_slice::<Value>(line.strip_prefix(b"\xef\xbb\xbf").unwrap_or(line))
        else {
            continue;
        };
        if let Some(cwd) = value["cwd"].as_str() {
            record(cwd);
        }
        let mut previous = None::<std::ops::Range<usize>>;
        for token in json_strings(line) {
            if let Some(key) = previous {
                let delimiter = &line[key.end..token.start];
                if delimiter
                    .iter()
                    .copied()
                    .filter(|b| !b.is_ascii_whitespace())
                    .eq([b':'])
                    && serde_json::from_slice::<String>(&line[key]).is_ok_and(|name| name == "cwd")
                {
                    let cwd: String = serde_json::from_slice(&line[token.clone()]).unwrap();
                    field(offset + token.start..offset + token.end, &cwd);
                }
            }
            previous = Some(token);
        }
    }
}

pub(super) fn translate_jsonl(
    raw: &[u8],
    rewrite: &PathRewrite,
    observe: impl FnMut(&str),
) -> (Vec<u8>, usize) {
    let mut output = Vec::with_capacity(raw.len());
    let (mut start, mut count) = (0, 0);
    cwd_fields(
        raw,
        || false,
        observe,
        |token, cwd| {
            let changed = rewrite.rewrite(cwd);
            if changed != cwd {
                output.extend(&raw[start..token.start]);
                output.extend(ascii_json(&changed).as_bytes());
                start = token.end;
                count += 1;
            }
        },
    );
    output.extend(&raw[start..]);
    (output, count)
}

pub(crate) fn encode_claude(path: &Path) -> String {
    path.to_string_lossy()
        .chars()
        .map(|c| {
            if c.is_ascii_alphanumeric() || c == '-' {
                c
            } else {
                '-'
            }
        })
        .collect()
}

pub(crate) fn is_transcript(path: &Path) -> bool {
    let name = path
        .file_name()
        .unwrap_or_default()
        .to_string_lossy()
        .to_lowercase();
    name.ends_with(".jsonl") || name.ends_with(".jsonl.gz")
}

pub(crate) fn session_id(path: &Path) -> String {
    let name = path.file_name().unwrap_or_default().to_string_lossy();
    let lower = name.to_ascii_lowercase();
    let length = if lower.ends_with(".jsonl.gz") {
        9
    } else if lower.ends_with(".jsonl") {
        6
    } else {
        0
    };
    name[..name.len() - length].to_owned()
}

pub(super) const GZIP_LIMIT: u64 = 1 << 30;

pub(super) fn gunzip(raw: &[u8]) -> Result<Vec<u8>> {
    let mut data = Vec::new();
    MultiGzDecoder::new(raw)
        .take(GZIP_LIMIT + 1)
        .read_to_end(&mut data)?;
    ensure!(
        data.len() as u64 <= GZIP_LIMIT,
        "compressed transcript is over 1 GiB"
    );
    Ok(data)
}

// Keeps the original time stamp of the compressed file.
pub(super) fn gzip(original: &[u8], data: &[u8]) -> Result<Vec<u8>> {
    let mut encoder = GzBuilder::new()
        .mtime(u32::from_le_bytes(original[4..8].try_into()?))
        .write(Vec::new(), Compression::best());
    encoder.write_all(data)?;
    Ok(encoder.finish()?)
}

pub(crate) fn deck_tail<'a>(path: &'a Path) -> Option<&'a Path> {
    crate::compat::DECK_DIRS
        .into_iter()
        .find_map(|name| path.strip_prefix(name).ok())
}

pub(crate) fn claude_entry(path: &Path, home: &Path) -> Result<bool> {
    let Some(rest) = relative(path, home) else {
        return Ok(false);
    };
    let count = rest.components().count();
    if let Some(tail) = deck_tail(rest) {
        if tail.components().count() >= 4 && tail.starts_with("archive/.claude/projects") {
            return Ok(plain(path.parent().unwrap(), home, true)?);
        }
    }
    let mut parts = rest.components();
    let Some(config) = parts.next() else {
        return Ok(false);
    };
    let config = path_key(Path::new(config.as_os_str()));
    let projects = parts
        .next()
        .is_some_and(|p| path_key(Path::new(p.as_os_str())) == "projects");
    if count >= 3 && (config == ".claude" || config.starts_with(".claude-")) && projects {
        return Ok(count == 3 || plain(path.parent().unwrap(), home, true)?);
    }
    Ok(false)
}

pub(crate) fn claude_session(path: &Path, home: &Path) -> Result<bool> {
    Ok(is_transcript(path)
        && !super::has_parent(path)
        && relative(path, home).is_some_and(|rest| rest.components().count() >= 4)
        && claude_entry(path, home)?)
}

pub(super) fn sorted_children(path: &Path) -> Result<Vec<PathBuf>> {
    let mut children = fs::read_dir(path)?
        .map(|r| r.map(|e| e.path()))
        .collect::<std::io::Result<Vec<_>>>()?;
    children.sort_by_key(|p| path_key(p));
    Ok(children)
}

// The listing carries the metadata on Windows, so no file is opened.
fn listing(path: &Path) -> Result<Vec<(PathBuf, Metadata)>> {
    let mut children = fs::read_dir(path)?
        .map(|entry| entry.and_then(|entry| Ok((entry.path(), entry.metadata()?))))
        .collect::<std::io::Result<Vec<_>>>()?;
    children.sort_by_cached_key(|(path, _)| path_key(path));
    Ok(children)
}

pub(super) fn descendants(path: &Path) -> Result<Vec<(PathBuf, Metadata)>> {
    let mut result = Vec::new();
    for (child, info) in listing(path)? {
        let children = if info.is_dir() && !linked(&info) {
            descendants(&child)?
        } else {
            Vec::new()
        };
        result.push((child, info));
        result.extend(children);
    }
    Ok(result)
}

fn account_ids(locations: &Locations) -> HashMap<String, String> {
    let mut ids = HashMap::new();
    if let Ok(raw) = fs::read(locations.plugin().join("accounts.json")) {
        if let Ok(value) = serde_json::from_slice::<Value>(&raw) {
            for row in value["accounts"].as_array().into_iter().flatten() {
                if !row.is_object() {
                    break;
                }
                if let Some(config) = row["config_dir"].as_str().filter(|s| !s.is_empty()) {
                    let Some(id) = row.get("id") else { break };
                    ids.insert(
                        path_key(Path::new(config)),
                        id.as_str().map_or_else(|| id.to_string(), str::to_owned),
                    );
                }
            }
        }
    }
    ids
}

pub(crate) struct TranscriptEdit {
    pub path: PathBuf,
    pub expected: Signature,
    pub content: Vec<u8>,
    pub count: usize,
}

#[derive(Default)]
pub(crate) struct SessionPlan {
    pub edits: Vec<TranscriptEdit>,
    pub snapshots: BTreeSet<PathBuf>,
    pub changes: BTreeMap<PathBuf, (usize, bool)>,
    pub transcript_updates: Vec<PathBuf>,
    pub renames: Vec<Vec<String>>,
    pub links: Vec<(PathBuf, PathBuf, PathBuf, PathBuf, bool)>,
    pub chats: BTreeMap<PathBuf, (String, String, SystemTime)>,
    pub skipped: Vec<String>,
}

fn name(path: &Path) -> &str {
    path.file_name().and_then(|n| n.to_str()).unwrap_or("")
}
fn spelling(path: &Path) -> String {
    path.to_string_lossy().into_owned()
}

impl SessionPlan {
    fn add_rename(
        &mut self,
        from: &Path,
        to: &Path,
        info: &Metadata,
        children: Vec<(PathBuf, Metadata)>,
    ) {
        self.renames
            .push(vec!["rename".into(), spelling(from), spelling(to)]);
        for (path, info) in
            std::iter::once((from, info)).chain(children.iter().map(|(p, i)| (p.as_path(), i)))
        {
            if !info.is_dir() || linked(info) {
                let transcript = is_transcript(path);
                self.changes
                    .entry(path.to_owned())
                    .or_insert((0, transcript));
                if transcript && !self.transcript_updates.iter().any(|entry| entry == path) {
                    self.transcript_updates.push(path.to_owned());
                }
            }
            if info.is_file() && !linked(info) {
                self.snapshots.insert(path.to_owned());
            }
        }
    }

    fn merge_claude(&mut self, source: &Path, target: &Path) -> Result<bool> {
        let mut empty = true;
        for path in sorted_children(source)? {
            let info = fs::symlink_metadata(&path)?;
            let destination = target.join(path.file_name().unwrap());
            let directory = info.is_dir() && !linked(&info);
            if !lexists(&destination) {
                self.add_rename(
                    &path,
                    &destination,
                    &info,
                    if directory {
                        descendants(&path)?
                    } else {
                        Vec::new()
                    },
                );
            } else if directory && plain(&destination, target, true)? {
                empty = self.merge_claude(&path, &destination)? && empty;
            } else {
                self.skipped.push(format!(
                    "{}: kept because {} already exists",
                    path.display(),
                    destination.display()
                ));
                empty = false;
            }
        }
        if empty {
            self.renames.push(vec!["rmdir".into(), spelling(source)]);
        }
        Ok(empty)
    }
}

// Which project folder name a `cwd` stands for, before and after the move.
fn encodings(
    cwd: &str,
    bases: &HashSet<String>,
    rewrite: &PathRewrite,
    home: &Path,
    old_cwds: &mut HashSet<String>,
    new_cwds: &mut HashMap<String, String>,
) {
    let path = cwd.strip_prefix("\\\\?\\").unwrap_or(cwd);
    let unc;
    let path = if let Some(rest) = cwd.strip_prefix("\\\\?\\UNC\\") {
        unc = format!("\\\\{rest}");
        Path::new(&unc)
    } else {
        Path::new(path)
    };
    if !path.is_absolute() {
        return;
    }
    let Some(candidate) = path
        .ancestors()
        .find(|p| bases.contains(&path_key(Path::new(&encode_claude(p)))))
    else {
        return;
    };
    let value = spelling(candidate);
    let changed = rewrite.rewrite(&value);
    if changed == value {
        old_cwds.insert(path_key(candidate));
    } else {
        let encoded = absolute(Path::new(&changed), home).map_or_else(
            |_| encode_claude(Path::new(&changed)),
            |p| encode_claude(&p),
        );
        new_cwds.insert(path_key(Path::new(&encoded)), encoded);
    }
}

fn compressed(path: &Path) -> bool {
    name(path).to_ascii_lowercase().ends_with(".gz")
}

pub(crate) fn plan_sessions(
    source: &Path,
    target: &Path,
    locations: &Locations,
) -> Result<SessionPlan> {
    plan_sessions_with(source, target, locations, &Job::new(), true)
}

/// `keep` keeps the rewritten transcripts, for a run that writes them.
pub(super) fn plan_sessions_with(
    source: &Path,
    target: &Path,
    locations: &Locations,
    job: &Job,
    keep: bool,
) -> Result<SessionPlan> {
    let home = &locations.home;
    let rewrite = PathRewrite::new(source, target, home);
    let mut plan = SessionPlan::default();
    let mut configs = vec![home.join(".claude")];
    if home.is_dir() {
        configs.extend(
            sorted_children(home)?
                .into_iter()
                .filter(|p| path_key(Path::new(name(p))).starts_with(".claude-")),
        );
    }
    configs.push(locations.deck().join("archive").join(".claude"));
    let mut real = Vec::new();
    let mut aliases = Vec::new();
    for config in configs {
        let root = config.join("projects");
        if !plain(&root, home, true)? {
            continue;
        }
        let (links, folders): (Vec<_>, Vec<_>) = listing(&root)?
            .into_iter()
            .partition(|(_, info)| linked(info));
        real.extend(folders.into_iter().filter(|(_, info)| info.is_dir()));
        let found = job.map(job.threads(), &links, |(folder, info)| -> Result<_> {
            match fs::canonicalize(folder) {
                Ok(_) => Ok(Some((
                    folder.clone(),
                    resolve(folder)?,
                    !info.file_type().is_symlink() || super::filesystem::is_junction(folder)?,
                ))),
                Err(error) if missing(&error) => Ok(None),
                Err(error) => Err(error.into()),
            }
        })?;
        for alias in found {
            aliases.extend(alias?);
        }
    }

    let mut destinations = HashMap::new();
    let physical: HashSet<_> = real.iter().map(|(path, _)| path_key(path)).collect();
    let folders: BTreeMap<_, _> = real
        .iter()
        .map(|(path, _)| (path_key(path), path))
        .chain(aliases.iter().map(|(_, path, _)| (path_key(path), path)))
        .collect();
    let ids = account_ids(locations);
    let folders: Vec<_> = folders.into_iter().collect();
    let listed = job.map(job.threads(), &folders, |(_, folder)| -> Result<Vec<_>> {
        Ok(descendants(folder)?
            .into_iter()
            .filter(|(file, info)| is_transcript(file) && info.is_file() && !linked(info))
            .collect())
    })?;
    let listed = listed.into_iter().collect::<Result<Vec<_>>>()?;
    let counts: Vec<_> = listed.iter().map(Vec::len).collect();
    let files: Vec<_> = listed.into_iter().flatten().collect();
    let bytes: u64 = files.iter().map(|(_, info)| info.len()).sum();
    let mention = Mention::new(source);
    let (read, done) = (AtomicU64::new(0), AtomicUsize::new(0));
    let scans = job.map(job.threads(), &files, |(file, info)| {
        let log = logs::scan(
            job,
            file,
            Some(info),
            compressed(file),
            &rewrite,
            Some(&mention),
            keep,
        );
        let read = read.fetch_add(info.len(), Ordering::Relaxed) + info.len();
        let done = done.fetch_add(1, Ordering::Relaxed) + 1;
        job.step(
            Stage::Chats,
            read as f64 / bytes.max(1) as f64,
            done,
            files.len(),
        );
        log
    })?;
    job.step(Stage::Chats, 1.0, files.len(), files.len());

    let mut scans = files.into_iter().zip(scans);
    for ((key, folder), count) in folders.into_iter().zip(counts) {
        let is_real = physical.contains(&key);
        let mut old_cwds = HashSet::new();
        let mut new_cwds = HashMap::new();
        let mut seen = HashSet::new();
        let mut unread = Vec::new();
        let mut bases = HashSet::from([path_key(Path::new(name(folder)))]);
        bases.extend(
            aliases
                .iter()
                .filter(|(_, canonical, _)| path_key(canonical) == key)
                .map(|(alias, _, _)| path_key(Path::new(name(alias)))),
        );
        for ((file, _), log) in scans.by_ref().take(count) {
            let Log {
                signature: expected,
                facts,
                content,
            } = log?;
            if is_real
                && path_key(Path::new(name(folder))) == path_key(Path::new(&encode_claude(source)))
            {
                plan.snapshots.insert(file.clone());
            }
            let Some(facts) = facts else {
                unread.push(file);
                continue;
            };
            let account = folder.parent().unwrap().parent().unwrap();
            for cwd in &facts.cwds {
                if seen.insert(cwd.clone()) {
                    encodings(cwd, &bases, &rewrite, home, &mut old_cwds, &mut new_cwds);
                }
                if rewrite.rewrite(cwd) != *cwd {
                    let id = ids.get(&path_key(account)).cloned().unwrap_or_else(|| {
                        if path_key(account) == path_key(&home.join(".claude")) {
                            "main".into()
                        } else {
                            name(account).into()
                        }
                    });
                    plan.chats
                        .insert(file.clone(), (session_id(&file), id, expected.modified));
                    if is_real {
                        plan.snapshots.insert(file.clone());
                    }
                }
            }
            let count = facts.count(&rewrite);
            if count > 0 && is_real {
                plan.changes.insert(file.clone(), (count, true));
                plan.transcript_updates.push(file.clone());
                plan.edits.push(TranscriptEdit {
                    path: file,
                    expected,
                    content,
                    count,
                });
            } else if count > 0 {
                plan.skipped.push(format!(
                    "{}: Claude junction target is outside the configured projects directories",
                    file.display()
                ));
            }
        }
        // A file that never mentions the source can still say the folder also belongs elsewhere.
        if new_cwds.len() == 1 && old_cwds.is_empty() {
            let logs = job.map(job.threads(), &unread, |file| {
                logs::scan(job, file, None, compressed(file), &rewrite, None, false)
            })?;
            for log in logs {
                for cwd in log?.facts.iter().flat_map(|facts| &facts.cwds) {
                    if seen.insert(cwd.clone()) {
                        encodings(cwd, &bases, &rewrite, home, &mut old_cwds, &mut new_cwds);
                    }
                }
            }
        }
        if new_cwds.len() == 1 && old_cwds.is_empty() {
            destinations.insert(key, new_cwds.into_values().next().unwrap());
        } else if !new_cwds.is_empty() {
            plan.skipped.push(format!(
                "{}: ambiguous Claude project encoding; kept directory name",
                folder.display()
            ));
        }
    }

    let mut physical_moves = HashMap::new();
    let mut reserved = HashSet::new();
    for (folder, info) in real {
        let key = path_key(&folder);
        let Some(destination) = destinations.get(&key) else {
            continue;
        };
        let target = folder.with_file_name(destination);
        let target_key = path_key(&target);
        if key == target_key {
            continue;
        }
        if reserved.contains(&target_key) {
            plan.skipped.push(format!(
                "{}: Claude destination reserved by another project: {}",
                folder.display(),
                target.display()
            ));
        } else if physical.contains(&target_key)
            && destinations
                .get(&target_key)
                .is_some_and(|next| path_key(&target.with_file_name(next)) != target_key)
        {
            plan.skipped.push(format!(
                "{}: Claude destination is also being migrated: {}",
                folder.display(),
                target.display()
            ));
        } else if !lexists(&target) {
            plan.add_rename(&folder, &target, &info, descendants(&folder)?);
            reserved.insert(target_key);
            physical_moves.insert(key, target);
        } else if plain(&target, folder.parent().unwrap(), true)? {
            plan.merge_claude(&folder, &target)?;
            reserved.insert(target_key);
            physical_moves.insert(key, target);
        } else {
            plan.skipped.push(format!(
                "{}: Claude destination is linked or is not a directory: {}",
                folder.display(),
                target.display()
            ));
        }
    }
    for (alias, canonical, junction) in aliases {
        let key = path_key(&canonical);
        let mut target =
            alias.with_file_name(destinations.get(&key).map_or(name(&alias), String::as_str));
        if path_key(&target) != path_key(&alias) {
            if reserved.contains(&path_key(&target)) || lexists(&target) {
                plan.skipped.push(format!(
                    "{}: kept junction or symlink because {} already exists",
                    alias.display(),
                    target.display()
                ));
                target = alias.clone();
            } else {
                plan.add_rename(&alias, &target, &fs::symlink_metadata(&alias)?, Vec::new());
                reserved.insert(path_key(&target));
            }
        }
        if let Some(new) = physical_moves.get(&key) {
            plan.changes.entry(alias.clone()).or_insert((0, false));
            plan.links.push((
                alias.clone(),
                target,
                fs::read_link(&alias)?,
                new.clone(),
                junction,
            ));
        }
    }
    Ok(plan)
}
