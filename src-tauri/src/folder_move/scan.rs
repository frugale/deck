use super::apps::{children, filename, suffix, AppPlan, Content};
use super::backup::{generic_root, sidecar};
use super::config::{compact, rewrite_encoded, translate_json, SavedPaths};
use super::filesystem::{linked, signature};
use super::sql::Kind;
use super::{one_line, plain, relative, restart, xml};
use crate::compat::under;
use anyhow::{bail, ensure, Result};
use serde_json::Value;
use std::collections::{BTreeMap, BTreeSet};
use std::fs::{self, File};
use std::io::{self, Read, Seek};
use std::path::Path;
use std::time::{Duration, Instant};

const CONFIG_LIMIT: u64 = 20 * 1024 * 1024;

fn ignored(name: &str) -> bool {
    matches!(
        name,
        "cache"
            | "caches"
            | "code cache"
            | "gpucache"
            | "shadercache"
            | "dawncache"
            | "crashpad"
            | "crashes"
            | "crashdumps"
            | "logs"
            | "log"
            | "sessions"
            | "session storage"
            | "browser history"
            | "history"
            | "temp"
            | "tmp"
            | "ebwebview"
            | "grshadercache"
            | "graphitedawncache"
            | "dawnwebgpucache"
            | "dawngraphitecache"
            | "service worker"
            | "blob_storage"
    )
}

fn skip_dir(name: &str) -> bool {
    let name = name.to_lowercase();
    ignored(&name)
        || matches!(name.as_str(), "leveldb" | "indexeddb")
        || [".leveldb", ".indexeddb"]
            .iter()
            .any(|suffix| name.ends_with(suffix))
}

pub(super) fn format(path: &Path, raw: &[u8]) -> &'static str {
    let names: BTreeSet<_> = path
        .iter()
        .map(|p| p.to_string_lossy().to_lowercase())
        .collect();
    let any = |parts: &[&str]| parts.iter().any(|part| names.contains(*part));
    let name = filename(path).to_lowercase();
    let suffix = suffix(path);
    if any(&["leveldb", "indexeddb"]) || matches!(suffix.as_str(), "ldb" | "sst") {
        "LevelDB"
    } else if any(&["history", "sessions", "session storage", "browser history"])
        || matches!(name.as_str(), "history" | "places.sqlite")
    {
        "browser history/sessions"
    } else if any(&["crashpad", "crashes", "crashdumps"])
        || matches!(suffix.as_str(), "dmp" | "mdmp")
    {
        "crash dump"
    } else if suffix == "log" || any(&["logs", "log"]) {
        "log"
    } else if names.iter().any(|name| ignored(name)) {
        "cache"
    } else if ["-wal", "-shm", "-journal"]
        .iter()
        .any(|ending| name.ends_with(ending))
    {
        "SQLite sidecar"
    } else if raw.starts_with(b"SQLite format 3\0") {
        "sqlite"
    } else if matches!(
        suffix.as_str(),
        "json" | "xml" | "ini" | "toml" | "yaml" | "yml" | "cfg" | "txt" | "plist"
    ) && !raw.starts_with(b"bplist00")
    {
        "text"
    } else {
        "binary"
    }
}

impl AppPlan {
    pub(super) fn inspect_manual(&mut self, roaming: &Path, local: &Path) -> Result<()> {
        let desktop = under(roaming, "GitHub Desktop/IndexedDB");
        if plain(&desktop, roaming, true)? {
            for dir in children(&desktop)? {
                if filename(&dir).to_lowercase().ends_with("leveldb") && plain(&dir, roaming, true)?
                {
                    for path in children(&dir)? {
                        self.manual_probe(&path, roaming, "GitHub Desktop");
                    }
                }
            }
        }
        let studio = under(local, "Microsoft/VisualStudio");
        if plain(&studio, local, true)? {
            for version in children(&studio)? {
                self.manual_probe(&version.join("privateregistry.bin"), local, "VS 2019");
            }
        }
        Ok(())
    }

    fn manual_probe(&mut self, path: &Path, base: &Path, owner: &str) {
        let probe = || -> Result<bool> {
            if !plain(path, base, false)? {
                return Ok(false);
            }
            let mut raw = Vec::new();
            File::open(path)?
                .take(CONFIG_LIMIT + 1)
                .read_to_end(&mut raw)?;
            // LevelDB parsing is lazy in Python. Plain sightings short-circuit it.
            Ok(self.saved.mentions(&raw)
                || (raw.len() as u64 <= CONFIG_LIMIT
                    && matches!(suffix(path).as_str(), "ldb" | "sst")
                    && leveldb_mentions(&raw, &self.saved, None)?))
        };
        match probe() {
            Ok(true) if owner == "GitHub Desktop" => {
                let note = "The old entry stays as missing.";
                self.update(owner, "re-add", path, true, note);
                self.manual_entry(
                    owner,
                    note,
                    &format!(
                        "Run github open \"{}\" or add the local repository.",
                        self.target.display()
                    ),
                );
            }
            Ok(true) => self.manual_update(
                owner,
                path,
                "Git repo list in privateregistry.bin",
                "Reopen the project in Visual Studio.",
            ),
            Ok(false) => {}
            Err(error) => self.skipped.push(format!(
                "{}: could not check for manual migration: {}",
                path.display(),
                error
            )),
        }
    }

    pub(super) fn generic(
        &mut self,
        roaming: &Path,
        local: &Path,
        home: &Path,
        processes: &BTreeMap<u32, String>,
    ) -> Result<()> {
        let deadline = Instant::now() + Duration::from_secs(20);
        let mut seen = BTreeSet::new();
        let xml_paths = SavedPaths::new(&self.source, &self.target, true);
        for base in [roaming, local, home] {
            if !seen.insert(base) || !plain(base, base, true)? {
                continue;
            }
            for app in children(base)? {
                if Instant::now() >= deadline {
                    self.skipped
                        .push("Generic saved-path scan stopped after 20 s.".to_owned());
                    return Ok(());
                }
                let name = filename(&app);
                if !generic_root(name, base == home)
                    || skip_dir(name)
                    || relative(&app, &self.source).is_some()
                    || relative(&app, &self.target).is_some()
                {
                    continue;
                }
                let result = (|| {
                    if !plain(&app, base, true)? {
                        return Ok(());
                    }
                    let mut pending = vec![(app.clone(), 0)];
                    while let Some((parent, depth)) = pending.pop() {
                        if Instant::now() >= deadline {
                            break;
                        }
                        for path in children(&parent)? {
                            if Instant::now() >= deadline {
                                break;
                            }
                            let result = (|| {
                                let info = fs::symlink_metadata(&path)?;
                                let microsoft = name.eq_ignore_ascii_case("microsoft");
                                if (microsoft
                                    && relative(&path, &app.join("VisualStudio")).is_some()
                                    && (filename(&path).starts_with("16.0_")
                                        || filename(&path) == "privateregistry.bin"))
                                    || linked(&info)
                                    || relative(&path, &self.source).is_some()
                                    || self.edits.iter().any(|edit| edit.path == path)
                                {
                                    return Ok(());
                                }
                                if info.is_dir() && depth < 2 && !skip_dir(filename(&path)) {
                                    pending.push((path.clone(), depth + 1));
                                }
                                if info.is_file() {
                                    let rest = path.strip_prefix(&app)?;
                                    let owner = if microsoft && depth != 0 {
                                        rest.iter()
                                            .next()
                                            .and_then(|name| name.to_str())
                                            .unwrap_or(name)
                                    } else {
                                        name
                                    };
                                    self.generic_file(
                                        &path,
                                        rest,
                                        owner,
                                        info.len(),
                                        processes,
                                        deadline,
                                        &xml_paths,
                                    )?;
                                }
                                Ok(())
                            })();
                            if let Err(error) = result {
                                self.unreadable(&path, error);
                            }
                        }
                    }
                    Ok(())
                })();
                if let Err(error) = result {
                    self.unreadable(&app, error);
                }
                if Instant::now() >= deadline {
                    self.skipped
                        .push("Generic saved-path scan stopped after 20 s.".to_owned());
                    return Ok(());
                }
            }
        }
        Ok(())
    }

    fn unreadable(&mut self, path: &Path, error: anyhow::Error) {
        if error.downcast_ref::<io::Error>().is_some_and(|e| {
            e.kind() == io::ErrorKind::PermissionDenied || matches!(e.raw_os_error(), Some(32 | 33))
        }) {
            self.locked += 1;
        } else {
            self.skipped.push(format!(
                "{}: could not check saved paths: {}",
                path.display(),
                one_line(error)
            ));
        }
    }

    fn generic_file(
        &mut self,
        path: &Path,
        rest: &Path,
        owner: &str,
        size: u64,
        processes: &BTreeMap<u32, String>,
        deadline: Instant,
        xml_paths: &SavedPaths,
    ) -> Result<()> {
        let mut file = File::open(path)?;
        let mut raw = Vec::new();
        (&mut file).take(16).read_to_end(&mut raw)?;
        let mut kind = if size > CONFIG_LIMIT {
            "file over 20 MB"
        } else {
            format(rest, &raw)
        };
        if kind == "sqlite" {
            let wal = sidecar(path, "-wal");
            if fs::metadata(wal).is_ok_and(|info| info.is_file() && info.len() > CONFIG_LIMIT) {
                kind = "SQLite WAL over 20 MB";
            } else {
                let running = processes
                    .values()
                    .any(|name| restart::owner_process(owner, name));
                return self.sqlite(path, owner, Kind::Generic, Some(deadline), running);
            }
        }
        file.rewind()?;
        raw.clear();
        let suffix = suffix(path);
        if kind == "LevelDB" && matches!(suffix.as_str(), "ldb" | "sst") && size <= CONFIG_LIMIT {
            (&mut file).take(CONFIG_LIMIT + 1).read_to_end(&mut raw)?;
            if raw.len() as u64 <= CONFIG_LIMIT
                && leveldb_mentions(&raw, &self.saved, Some(deadline))?
            {
                self.manual_update(
                    owner,
                    path,
                    "found in LevelDB, not rewritable",
                    "Update the saved path in the app.",
                );
                return Ok(());
            }
            file.rewind()?;
            raw.clear();
        }
        if kind == "text" {
            let expected = Some(signature(path)?);
            (&mut file).take(CONFIG_LIMIT + 1).read_to_end(&mut raw)?;
            if raw.len() as u64 <= CONFIG_LIMIT {
                match rewrite_encoded(&raw, |text| {
                    generic_text(text, &suffix, &self.saved, xml_paths)
                }) {
                    Ok((bytes, count)) => {
                        self.save_edit(
                            path.to_owned(),
                            owner,
                            Content::Text {
                                expected,
                                bytes,
                                safe: None,
                            },
                            count,
                            true,
                        );
                        return Ok(());
                    }
                    Err(error) if error.to_string().starts_with("rewrite would break") => {
                        return Err(error)
                    }
                    Err(_) => kind = "binary",
                }
            } else {
                kind = "file over 20 MB";
            }
        }
        let mut chunk = vec![0; 256 * 1024];
        while Instant::now() < deadline {
            let size = file.read(&mut chunk)?;
            raw.extend_from_slice(&chunk[..size]);
            if self.saved.mentions(&raw) {
                self.manual_update(
                    owner,
                    path,
                    &format!("found in {kind}, not rewritable"),
                    "Update the saved path in the app.",
                );
                break;
            }
            if size == 0 {
                break;
            }
            let keep = raw.len().saturating_sub(self.saved.overlap);
            raw.drain(..keep);
        }
        Ok(())
    }
}

fn generic_text(
    text: &str,
    suffix: &str,
    saved: &SavedPaths,
    xml_paths: &SavedPaths,
) -> Result<(String, usize)> {
    if suffix == "json" {
        if let Ok(mut value) = serde_json::from_str(text) {
            if let Ok(parsed_count) = translate_json(&mut value, &|s| saved.rewrite(s).0) {
                if parsed_count == 0 {
                    return Ok((text.to_owned(), 0));
                }
                let (new, count) = saved.rewrite(text);
                if serde_json::from_str::<Value>(&new).is_ok_and(|new| new == value) {
                    return Ok((new, count));
                }
                let mut new = if text.trim().contains('\n') {
                    serde_json::to_string_pretty(&value)?
                } else {
                    compact(&value)
                };
                if text.ends_with('\n') {
                    new.push('\n');
                }
                return Ok((new, parsed_count));
            }
        }
    }
    if matches!(suffix, "xml" | "plist") {
        let (new, count) = xml_paths.rewrite(text);
        let document = |s: &str| {
            if s.trim_start().starts_with("<?xml") {
                s.split_once("?>").map_or("", |(_, tail)| tail)
            } else {
                s
            }
            .as_bytes()
            .to_vec()
        };
        if count > 0 && xml::validate(&document(text)).is_ok() {
            xml::validate(&document(&new)).map_err(|error| {
                anyhow::anyhow!("rewrite would break a well-formed document: {error}")
            })?;
        }
        return Ok((new, count));
    }
    Ok(saved.rewrite(text))
}

fn varint(data: &[u8], next: &mut usize) -> Result<usize> {
    let mut value = 0_u64;
    for shift in (0..64).step_by(7) {
        let Some(&byte) = data.get(*next) else { break };
        *next += 1;
        ensure!(shift < 63 || byte <= 1, "invalid LevelDB varint");
        value |= u64::from(byte & 127) << shift;
        if byte < 128 {
            return Ok(value.try_into()?);
        }
    }
    bail!("invalid LevelDB varint")
}

fn little(data: &[u8]) -> usize {
    data.iter()
        .enumerate()
        .fold(0, |value, (i, &b)| value | (usize::from(b) << (8 * i)))
}

fn snappy(data: &[u8]) -> Result<Vec<u8>> {
    let mut pos = 0;
    let len = varint(data, &mut pos)?;
    ensure!(len <= 64 * 1024 * 1024, "oversized Snappy block");
    let mut output = Vec::new();
    while let Some(&tag) = data.get(pos) {
        pos += 1;
        let kind = tag & 3;
        let mut size = usize::from(tag >> 2);
        if kind == 0 {
            if size >= 60 {
                let width = size - 59;
                let bytes = data
                    .get(pos..pos + width)
                    .ok_or_else(|| anyhow::anyhow!("invalid Snappy literal"))?;
                size = little(bytes);
                pos += width;
            }
            let size = size
                .checked_add(1)
                .ok_or_else(|| anyhow::anyhow!("invalid Snappy literal"))?;
            ensure!(
                size <= data.len() - pos && size <= len - output.len(),
                "invalid Snappy literal"
            );
            output.extend_from_slice(&data[pos..pos + size]);
            pos += size;
        } else {
            let width = [1, 2, 4][usize::from(kind - 1)];
            let bytes = data
                .get(pos..pos + width)
                .ok_or_else(|| anyhow::anyhow!("invalid Snappy copy"))?;
            let mut offset = little(bytes);
            pos += width;
            if kind == 1 {
                offset += usize::from(tag & 224) << 3;
                size = (size & 7) + 4;
            } else {
                size += 1;
            }
            ensure!(
                offset > 0 && offset <= output.len() && size <= len - output.len(),
                "invalid Snappy copy"
            );
            for _ in 0..size {
                output.push(output[output.len() - offset]);
            }
        }
    }
    ensure!(output.len() == len, "incomplete Snappy block");
    Ok(output)
}

fn entries(data: &[u8], mut found: impl FnMut(&[u8], &[u8]) -> Result<bool>) -> Result<bool> {
    ensure!(data.len() >= 4, "invalid LevelDB restart table");
    let (mut pos, mut key) = (0, Vec::new());
    let restarts = little(&data[data.len() - 4..]);
    ensure!(restarts < data.len() / 4, "invalid LevelDB restart table");
    let end = data.len() - 4 * (1 + restarts);
    while pos < end {
        let shared = varint(data, &mut pos)?;
        let unshared = varint(data, &mut pos)?;
        let len = varint(data, &mut pos)?;
        ensure!(
            shared <= key.len()
                && pos <= end
                && unshared <= end - pos
                && len <= end - pos - unshared,
            "invalid LevelDB entry"
        );
        key.truncate(shared);
        key.extend_from_slice(&data[pos..pos + unshared]);
        pos += unshared;
        if found(&key, &data[pos..pos + len])? {
            return Ok(true);
        }
        pos += len;
    }
    Ok(false)
}

fn leveldb_mentions(data: &[u8], saved: &SavedPaths, deadline: Option<Instant>) -> Result<bool> {
    ensure!(
        data.len() >= 48 && data.ends_with(b"\x57\xfb\x80\x8b\x24\x75\x47\xdb"),
        "invalid LevelDB footer"
    );
    let footer = data.len() - 48;
    let block = |handle: &[u8], mut next: usize| -> Result<std::borrow::Cow<'_, [u8]>> {
        let offset = varint(handle, &mut next)?;
        let size = varint(handle, &mut next)?;
        ensure!(
            offset <= footer && size <= footer - offset && footer - offset - size >= 5,
            "invalid LevelDB block handle"
        );
        let end = offset + size;
        match data[end] {
            0 => Ok(data[offset..end].into()),
            1 => Ok(snappy(&data[offset..end])?.into()),
            kind => bail!("unsupported LevelDB block compression {kind}"),
        }
    };
    let mut next = footer;
    varint(data, &mut next)?;
    varint(data, &mut next)?;
    entries(&block(data, next)?, |_, handle| {
        if deadline.is_some_and(|time| Instant::now() >= time) {
            return Ok(false);
        }
        entries(&block(handle, 0)?, |key, value| {
            Ok(deadline.is_none_or(|time| Instant::now() < time)
                && (saved.mentions(key) || saved.mentions(value)))
        })
    })
}
