// "Export first" and "Import chats…" of the folder move dialog: the Claude Code transcripts of a folder, as a zip the user keeps.
use crate::accounts::Accounts;
use crate::index::project_slug;
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use std::collections::BTreeSet;
use std::fs::{self, File, OpenOptions};
use std::io::{self, BufRead, BufReader, ErrorKind, Read, Seek, Write};
use std::path::{Path, PathBuf};
use std::sync::Mutex;
use tauri::{AppHandle, Manager};
use tauri_plugin_dialog::DialogExt;
use zip::{write::SimpleFileOptions, CompressionMethod, ZipArchive, ZipWriter};

const MANIFEST: &str = "manifest.json";
const MAX_MANIFEST: u64 = 16 << 20;
const MAX_FILES: usize = 100_000;
const MAX_TOTAL: u64 = 8 << 30;

#[derive(Serialize, Deserialize)]
struct Manifest {
    version: u32,
    cwd: String,
    sessions: Vec<Session>,
}

#[derive(Serialize, Deserialize)]
struct Session {
    id: String,
    cwd: String,
    files: Vec<String>,
}

type Result<T> = std::result::Result<T, Box<dyn std::error::Error + Send + Sync>>;

fn bad_archive() -> Box<dyn std::error::Error + Send + Sync> {
    crate::i18n::t("error.chats-archive", &[]).into()
}

fn key(path: &str) -> String {
    let path = path.replace('\\', "/");
    let path = path.trim_end_matches('/');
    if cfg!(windows) { path.to_lowercase() } else { path.to_owned() }
}

fn under(path: &str, base: &str) -> bool {
    let (path, base) = (key(path), key(base));
    path == base || path.strip_prefix(&base).is_some_and(|rest| rest.starts_with('/'))
}

fn valid_session(id: &str) -> bool {
    !id.is_empty() && id.len() <= 100 && id.bytes().all(|c| c.is_ascii_alphanumeric() || c == b'_' || c == b'-')
}

// One plain path component: nothing that climbs, names a drive or means something else to Windows.
fn valid_component(part: &str) -> bool {
    let stem = part.split('.').next().unwrap_or_default().to_ascii_uppercase();
    let device = matches!(stem.as_str(), "CON" | "PRN" | "AUX" | "NUL")
        || (stem.len() == 4 && (stem.starts_with("COM") || stem.starts_with("LPT")) && stem.as_bytes()[3].is_ascii_digit());
    !part.is_empty() && part.len() <= 255 && !part.ends_with(['.', ' ']) && !device
        && !part.chars().any(|c| c.is_control() || "\\/:*?\"<>|".contains(c))
}

fn recorded_cwd(path: &Path) -> Option<String> {
    let lines = BufReader::new(File::open(path).ok()?).split(b'\n').take(200);
    for line in lines {
        if let Ok(value) = serde_json::from_slice::<Value>(&line.ok()?) {
            if let Some(cwd) = value["cwd"].as_str().filter(|cwd| !cwd.is_empty()) {
                return Some(cwd.to_owned());
            }
        }
    }
    None
}

fn history_files(dir: &Path, prefix: &str, out: &mut Vec<(String, PathBuf)>) -> io::Result<()> {
    for entry in fs::read_dir(dir)? {
        let entry = entry?;
        let Some(name) = entry.file_name().to_str().map(str::to_owned).filter(|name| valid_component(name)) else { continue };
        let kind = entry.file_type()?;
        let name = format!("{prefix}/{name}");
        if kind.is_dir() {
            history_files(&entry.path(), &name, out)?;
        } else if kind.is_file() {
            out.push((name, entry.path()));
        }
    }
    Ok(())
}

// Every session that ran in `from` or inside it, with the files that belong to it: (archive name, file on disk).
fn collect(home: &Path, from: &Path) -> Result<(Manifest, Vec<(String, PathBuf)>)> {
    let cwd = from.to_string_lossy().into_owned();
    let slug = key(&project_slug(from));
    let projects = home.join(".claude/projects");
    let mut manifest = Manifest { version: 1, cwd: cwd.clone(), sessions: Vec::new() };
    let mut files = Vec::new();
    let mut seen = BTreeSet::new();
    let dirs = match fs::read_dir(&projects) {
        Ok(dirs) => dirs,
        Err(error) if error.kind() == ErrorKind::NotFound => return Ok((manifest, files)),
        Err(error) => return Err(error.into()),
    };
    for dir in dirs {
        let dir = dir?;
        let name = key(&dir.file_name().to_string_lossy());
        let own = name == slug;
        // The slug is lossy (`app-2` and `app/2` share one), so a subfolder is confirmed by the cwd its transcript records.
        if !dir.path().is_dir() || !(own || name.starts_with(&format!("{}-", slug.trim_end_matches('-')))) {
            continue;
        }
        for entry in fs::read_dir(dir.path())? {
            let path = entry?.path();
            let Some(id) = path.file_stem().and_then(|id| id.to_str()).filter(|id| valid_session(id)).map(str::to_owned) else { continue };
            if path.extension().is_none_or(|ext| ext != "jsonl") || !path.is_file() {
                continue;
            }
            let recorded = recorded_cwd(&path).filter(|found| under(found, &cwd) && key(&project_slug(Path::new(found))) == name);
            let Some(session_cwd) = recorded.or_else(|| own.then(|| cwd.clone())) else { continue };
            if !seen.insert(id.clone()) {
                continue;
            }
            let mut owned = vec![(format!("projects/{}/{id}.jsonl", project_slug(Path::new(&session_cwd))), path)];
            let history = home.join(".claude/file-history").join(&id);
            if history.is_dir() {
                history_files(&history, &format!("file-history/{id}"), &mut owned)?;
            }
            manifest.sessions.push(Session { id, cwd: session_cwd, files: owned.iter().map(|(name, _)| name.clone()).collect() });
            files.extend(owned);
        }
    }
    Ok((manifest, files))
}

fn create_archive(downloads: &Path, date: &str) -> io::Result<(PathBuf, File)> {
    fs::create_dir_all(downloads)?;
    for number in 1.. {
        let suffix = if number == 1 { String::new() } else { format!("-{number}") };
        let path = downloads.join(format!("frugal-chats-{date}{suffix}.zip"));
        match OpenOptions::new().write(true).create_new(true).open(&path) {
            Ok(file) => return Ok((path, file)),
            Err(error) if error.kind() == ErrorKind::AlreadyExists => continue,
            Err(error) => return Err(error),
        }
    }
    unreachable!()
}

fn write_archive(file: File, manifest: &Manifest, files: &[(String, PathBuf)]) -> Result<()> {
    let options = SimpleFileOptions::default().compression_method(CompressionMethod::Deflated).large_file(true);
    let mut zip = ZipWriter::new(file);
    zip.start_file(MANIFEST, options)?;
    zip.write_all(&serde_json::to_vec_pretty(manifest)?)?;
    for (name, path) in files {
        zip.start_file(name.as_str(), options)?;
        io::copy(&mut File::open(path)?, &mut zip)?;
    }
    zip.finish()?.sync_all()?;
    Ok(())
}

// The zip's path and how many chats it holds; no file is written when there are none.
fn export(home: &Path, from: &Path, date: &str) -> Result<(Option<PathBuf>, usize)> {
    let (manifest, files) = collect(home, from)?;
    if manifest.sessions.is_empty() {
        return Ok((None, 0));
    }
    let (path, file) = create_archive(&home.join("Downloads"), date)?;
    if let Err(error) = write_archive(file, &manifest, &files) {
        let _ = fs::remove_file(&path);
        return Err(error);
    }
    Ok((Some(path), manifest.sessions.len()))
}

fn expected_file(session: &Session, name: &str) -> bool {
    if name == format!("projects/{}/{}.jsonl", project_slug(Path::new(&session.cwd)), session.id) {
        return true;
    }
    name.strip_prefix(&format!("file-history/{}/", session.id)).is_some_and(|rest| rest.split('/').all(valid_component))
}

// Checks the whole archive before anything is written: the manifest, every entry name and that every entry unpacks.
fn validate<R: Read + Seek>(zip: &mut ZipArchive<R>) -> Result<Manifest> {
    if zip.len() > MAX_FILES + 1 {
        return Err(bad_archive());
    }
    let mut text = Vec::new();
    zip.by_name(MANIFEST).map_err(|_| bad_archive())?.take(MAX_MANIFEST + 1).read_to_end(&mut text)?;
    if text.len() as u64 > MAX_MANIFEST {
        return Err(bad_archive());
    }
    let manifest: Manifest = serde_json::from_slice(&text).map_err(|_| bad_archive())?;
    if manifest.version != 1 {
        return Err(bad_archive());
    }
    let mut listed = BTreeSet::new();
    for session in &manifest.sessions {
        let slug = project_slug(Path::new(&session.cwd));
        if !valid_session(&session.id) || session.cwd.is_empty() || slug.len() > 255 {
            return Err(bad_archive());
        }
        for name in &session.files {
            if !expected_file(session, name) || !listed.insert(name.as_str()) {
                return Err(bad_archive());
            }
        }
    }
    let mut found = 0;
    let mut total = 0u64;
    for index in 0..zip.len() {
        let entry = zip.by_index(index).map_err(|_| bad_archive())?;
        let name = entry.name().map_err(|_| bad_archive())?.into_owned();
        if name == MANIFEST {
            continue;
        }
        if !entry.is_file() || entry.is_symlink() || !listed.contains(name.as_str()) {
            return Err(bad_archive());
        }
        found += 1;
        let left = MAX_TOTAL - total;
        total += io::copy(&mut entry.take(left + 1), &mut io::sink()).map_err(|_| bad_archive())?;
        if total > MAX_TOTAL {
            return Err(bad_archive());
        }
    }
    if found != listed.len() {
        return Err(bad_archive());
    }
    Ok(manifest)
}

// How many files were restored and how many were left alone because they already exist.
fn import(home: &Path, archive: &Path) -> Result<(usize, usize)> {
    let mut zip = ZipArchive::new(File::open(archive)?).map_err(|_| bad_archive())?;
    let manifest = validate(&mut zip)?;
    let root = home.join(".claude");
    let (mut imported, mut skipped) = (0, 0);
    for name in manifest.sessions.iter().flat_map(|session| &session.files) {
        let path = name.split('/').fold(root.clone(), |path, part| path.join(part));
        fs::create_dir_all(path.parent().ok_or_else(bad_archive)?)?;
        let mut file = match OpenOptions::new().write(true).create_new(true).open(&path) {
            Ok(file) => file,
            Err(error) if error.kind() == ErrorKind::AlreadyExists => {
                skipped += 1;
                continue;
            }
            Err(error) => return Err(error.into()),
        };
        let copied = zip.by_name(name).map_err(io::Error::other).and_then(|mut entry| io::copy(&mut entry, &mut file));
        if let Err(error) = copied {
            drop(file);
            let _ = fs::remove_file(&path);
            return Err(error.into());
        }
        imported += 1;
    }
    Ok((imported, skipped))
}

fn home(app: &AppHandle) -> PathBuf {
    app.state::<Mutex<Accounts>>().lock().unwrap().home.clone()
}

#[tauri::command]
pub async fn chats_export(app: AppHandle, from: String, date: String) -> std::result::Result<Value, String> {
    tauri::async_runtime::spawn_blocking(move || {
        let home = home(&app);
        let valid_date = date.len() == 10 && date.bytes().enumerate().all(|(i, c)| if i == 4 || i == 7 { c == b'-' } else { c.is_ascii_digit() });
        let Some(from) = crate::projects_move::absolute(&from, &home).filter(|_| valid_date) else { return Err(crate::i18n::t("error.invalid-request", &[])) };
        let (path, chats) = export(&home, &from, &date).map_err(|error| error.to_string())?;
        Ok(json!({"path": path, "chats": chats}))
    })
    .await
    .map_err(|error| error.to_string())?
}

// Null when the user closes the picker.
#[tauri::command]
pub async fn chats_import(app: AppHandle, window: tauri::WebviewWindow) -> std::result::Result<Option<Value>, String> {
    tauri::async_runtime::spawn_blocking(move || {
        let Some(picked) = app.dialog().file().set_parent(&window).add_filter("ZIP", &["zip"]).blocking_pick_file() else { return Ok(None) };
        let path = picked.into_path().map_err(|error| error.to_string())?;
        let (imported, skipped) = import(&home(&app), &path).map_err(|error| error.to_string())?;
        let file = path.file_name().map(|name| name.to_string_lossy().into_owned()).unwrap_or_default();
        Ok(Some(json!({"file": file, "imported": imported, "skipped": skipped})))
    })
    .await
    .map_err(|error| error.to_string())?
}

#[cfg(test)]
mod tests {
    use super::*;

    struct Dir(PathBuf);

    impl Dir {
        fn new(name: &str) -> Self {
            let path = std::env::temp_dir().join(format!("frugal-chats-test-{}-{name}", std::process::id()));
            let _ = fs::remove_dir_all(&path);
            fs::create_dir_all(&path).unwrap();
            Self(path)
        }

        fn write(&self, name: &str, text: &str) {
            let path = self.0.join(name);
            fs::create_dir_all(path.parent().unwrap()).unwrap();
            fs::write(path, text).unwrap();
        }
    }

    impl Drop for Dir {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(&self.0);
        }
    }

    fn line(cwd: &Path) -> String {
        format!("{}\n", json!({"type": "user", "cwd": cwd}))
    }

    fn zipped(dir: &Dir, entries: &[(&str, &str)]) -> PathBuf {
        let path = dir.0.join("test.zip");
        let mut zip = ZipWriter::new(File::create(&path).unwrap());
        for (name, text) in entries {
            zip.start_file(*name, SimpleFileOptions::default()).unwrap();
            zip.write_all(text.as_bytes()).unwrap();
        }
        zip.finish().unwrap();
        path
    }

    fn manifest(files: &[&str]) -> String {
        json!({"version": 1, "cwd": "/work/app", "sessions": [{"id": "s1", "cwd": "/work/app", "files": files}]}).to_string()
    }

    fn rejected(dir: &Dir, entries: &[(&str, &str)]) {
        assert!(import(&dir.0, &zipped(dir, entries)).is_err(), "{entries:?}");
        assert!(!dir.0.join(".claude").exists(), "{entries:?}");
    }

    #[test]
    fn export_and_import_round_trip() {
        let (source, target) = (Dir::new("source"), Dir::new("target"));
        let from = source.0.join("work").join("app");
        let inside = from.join("api");
        let sibling = source.0.join("work").join("app-2");
        let slug = |path: &Path| project_slug(path);
        source.write(&format!(".claude/projects/{}/one.jsonl", slug(&from)), &line(&from));
        source.write(&format!(".claude/projects/{}/two.jsonl", slug(&inside)), &line(&inside));
        source.write(&format!(".claude/projects/{}/other.jsonl", slug(&sibling)), &line(&sibling));
        source.write(".claude/file-history/one/abc@v1", "before");
        source.write(".claude/file-history/other/abc@v1", "not ours");

        let (path, chats) = export(&source.0, &from, "2026-12-16").unwrap();
        let path = path.unwrap();
        assert_eq!(chats, 2);
        assert_eq!(path, source.0.join("Downloads/frugal-chats-2026-12-16.zip"));
        let mut zip = ZipArchive::new(File::open(&path).unwrap()).unwrap();
        let manifest = validate(&mut zip).unwrap();
        assert_eq!(manifest.version, 1);
        assert_eq!(manifest.cwd, from.to_string_lossy());
        assert_eq!(manifest.sessions.iter().map(|s| s.id.as_str()).collect::<BTreeSet<_>>(), BTreeSet::from(["one", "two"]));

        assert_eq!(import(&target.0, &path).unwrap(), (3, 0));
        let read = |name: String| fs::read_to_string(target.0.join(name)).unwrap();
        assert_eq!(read(format!(".claude/projects/{}/one.jsonl", slug(&from))), line(&from));
        assert_eq!(read(format!(".claude/projects/{}/two.jsonl", slug(&inside))), line(&inside));
        assert_eq!(read(".claude/file-history/one/abc@v1".into()), "before");
        assert!(!target.0.join(".claude/file-history/other").exists());

        let (second, _) = export(&source.0, &from, "2026-12-16").unwrap();
        assert_eq!(second.unwrap(), source.0.join("Downloads/frugal-chats-2026-12-16-2.zip"));
        let (third, _) = export(&source.0, &from, "2026-12-16").unwrap();
        assert_eq!(third.unwrap(), source.0.join("Downloads/frugal-chats-2026-12-16-3.zip"));
    }

    #[test]
    fn nothing_to_export_writes_no_file() {
        let home = Dir::new("empty");
        assert_eq!(export(&home.0, &home.0.join("work"), "2026-12-16").unwrap(), (None, 0));
        assert!(!home.0.join("Downloads").exists());
    }

    #[test]
    fn import_never_overwrites_an_existing_file() {
        let home = Dir::new("existing");
        let transcript = format!("projects/{}/s1.jsonl", project_slug(Path::new("/work/app")));
        let files = [transcript.as_str(), "file-history/s1/a@v1"];
        let zip = zipped(&home, &[(MANIFEST, &manifest(&files)), (files[0], "from the zip"), (files[1], "history")]);
        home.write(&format!(".claude/{transcript}"), "mine");
        assert_eq!(import(&home.0, &zip).unwrap(), (1, 1));
        assert_eq!(fs::read_to_string(home.0.join(".claude").join(&transcript)).unwrap(), "mine");
        assert_eq!(import(&home.0, &zip).unwrap(), (0, 2));
    }

    #[test]
    fn zip_without_a_valid_manifest_is_rejected() {
        let home = Dir::new("manifest");
        rejected(&home, &[("file-history/s1/a", "x")]);
        rejected(&home, &[(MANIFEST, "not json")]);
        rejected(&home, &[(MANIFEST, r#"{"version":2,"cwd":"/work/app","sessions":[]}"#)]);
    }

    #[test]
    fn zip_with_path_traversal_is_rejected() {
        let home = Dir::new("traversal");
        for name in ["file-history/s1/../../../evil", "../evil", "/etc/evil", "file-history/s1/C:evil", "file-history/s1/..\\evil", "file-history/s2/a", "projects/elsewhere/s1.jsonl", "settings.json"] {
            rejected(&home, &[(MANIFEST, &manifest(&[name])), (name, "x")]);
            rejected(&home, &[(MANIFEST, &manifest(&[])), (name, "x")]);
        }
        rejected(&home, &[(MANIFEST, &manifest(&["file-history/s1/missing"]))]);
    }
}
