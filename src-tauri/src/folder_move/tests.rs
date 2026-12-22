use super::backup::{undo, Backup, FolderState, UndoHooks};
use super::filesystem::{
    cleanup_source, copy_across_drives, create_link, linked, move_folder, recreated_links, Scratch,
};
use super::registry::{lock_state, log_move, read_state, timestamp, update_registry, State};
use super::sessions::{encode_claude, plan_sessions, rewrite_cwds};
use super::*;
use serde_json::{json, Value};
use std::process::Command;
use std::time::{Duration, SystemTime};

struct Fixture {
    _temp: Scratch,
    root: PathBuf,
    locations: Locations,
}

impl Fixture {
    fn new() -> Self {
        let temp = Scratch::new(&std::env::temp_dir(), "frugale-rust-move-test-").unwrap();
        let root = resolve(&temp.0).unwrap();
        let home = root.join("home");
        fs::create_dir(&home).unwrap();
        Self {
            _temp: temp,
            root,
            locations: Locations {
                home,
                appdata: None,
                local_appdata: None,
            },
        }
    }

    fn create(&self, path: &Path, data: impl AsRef<[u8]>) {
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        fs::write(path, data).unwrap();
    }
}

#[test]
fn same_drive_move() {
    let f = Fixture::new();
    let source = f.root.join("old");
    let target = f.root.join("nested").join("new");
    f.create(&source.join("sub").join("file"), "keep");
    let plan = prepare_folder(&source, &target, &f.root, false).unwrap();
    let mut publication = None;
    let cross_drive = move_folder(
        &source,
        &target,
        &plan.entries,
        &plan.links,
        |cross| {
            publication = Some(cross);
            Ok(())
        },
        |_| unreachable!(),
    )
    .unwrap();
    assert!(!cross_drive);
    assert_eq!(publication, Some(false));
    assert!(!source.exists());
    assert_eq!(fs::read(target.join("sub").join("file")).unwrap(), b"keep");
}

#[test]
fn copy_verification_failure_leaves_source_intact() {
    let f = Fixture::new();
    let source = f.root.join("old");
    let staged = f.root.join("staged");
    let target = f.root.join("new");
    let old = source.join("file");
    f.create(&old, "same size");
    f.create(&staged.join("file"), "different");
    let plan = prepare_folder(&source, &target, &f.root, false).unwrap();
    let error = filesystem::verify_copy(&source, &staged, &plan.entries, &plan.links).unwrap_err();
    assert_eq!(
        error.to_string(),
        format!("copy verification failed: {}", old.display())
    );
    assert_eq!(fs::read(&old).unwrap(), b"same size");
    assert!(!target.exists());

    fs::write(&old, "new contents").unwrap();
    let error = copy_across_drives(&source, &target, &plan.entries, &plan.links).unwrap_err();
    assert_eq!(error.to_string(), "project changed during copy");
    assert_eq!(fs::read(&old).unwrap(), b"new contents");
    assert!(!target.exists());
}

#[test]
fn verified_copy_preserves_internal_junctions_and_external_targets() {
    let f = Fixture::new();
    let source = f.root.join("old");
    let target = f.root.join("new");
    let external = f.root.join("external");
    let file = source.join("real").join("file");
    f.create(&file, "inside");
    #[cfg(windows)]
    {
        let mut permissions = fs::metadata(&file).unwrap().permissions();
        permissions.set_readonly(true);
        fs::set_permissions(&file, permissions).unwrap();
    }
    f.create(&external.join("file"), "outside");
    let junction = cfg!(windows);
    create_link(
        &source.join("inside"),
        &source.join("real"),
        junction,
        true,
        &source.join("inside"),
    )
    .unwrap();
    create_link(
        &source.join("outside"),
        &external,
        junction,
        true,
        &source.join("outside"),
    )
    .unwrap();
    let plan = prepare_folder(&source, &target, &f.root, false).unwrap();
    assert!(linked(
        &fs::symlink_metadata(source.join("inside")).unwrap()
    ));
    assert_eq!(plan.entries.len(), 4);
    copy_across_drives(&source, &target, &plan.entries, &plan.links).unwrap();
    assert_eq!(
        resolve(&target.join("inside")).unwrap(),
        target.join("real")
    );
    assert_eq!(resolve(&target.join("outside")).unwrap(), external);
    assert_eq!(recreated_links(&target, &plan.links, true).len(), 2);
    assert_eq!(cleanup_source(&source, &target, &plan.entries), None);
    assert!(!source.exists());
    assert_eq!(fs::read(external.join("file")).unwrap(), b"outside");
}

#[test]
fn backup_manifest_uses_python_format() {
    let f = Fixture::new();
    let source = f.root.join("old");
    let target = f.root.join("new");
    let State { root, .. } = read_state(&f.locations).unwrap();
    let row = json!({"name":"old", "path":source, "last_used":123, "source":"hook", "extra":true});
    f.create(
        &f.locations.index(),
        serde_json::to_vec(&json!({"root":root,"projects":[row]})).unwrap(),
    );
    let old = f
        .locations
        .home
        .join(".claude")
        .join("projects")
        .join(encode_claude(&source))
        .join("chat.jsonl");
    let transcript = serde_json::to_vec(&json!({"cwd":source})).unwrap();
    f.create(&old, &transcript);
    let state = read_state(&f.locations).unwrap();
    let plan = plan_sessions(&source, &target, &f.locations).unwrap();
    let mut backup = Backup::create(&f.locations, &source, &target, &state).unwrap();
    backup.snapshot_sessions(&plan).unwrap();
    let name = backup.path.file_name().unwrap().to_str().unwrap();
    assert_eq!(name.len(), 22);
    assert_eq!(&name[8..9], "T");
    assert!(name.ends_with('Z'));
    let manifest: Value =
        serde_json::from_slice(&fs::read(backup.path.join("manifest.json")).unwrap()).unwrap();
    let ino = filesystem::signature(&old)
        .unwrap()
        .inode
        .map(|n| u64::try_from(n).unwrap());
    assert_eq!(
        manifest,
        json!({
            "from":source, "to":target,
            "files": {
                (f.locations.index().to_str().unwrap()): {"backup":"projects.json", "sqlite":false},
                (old.to_str().unwrap()): {"backup":"file-0", "sqlite":false, "inode":ino}
            },
            "owners":[], "index":[[0,row]], "folder":false, "applied":[], "renames":[], "links":[],
            "worktrees":[source], "journal":[]
        })
    );
    assert_eq!(fs::read(backup.path.join("file-0")).unwrap(), transcript);
    assert_eq!(fs::read(&old).unwrap(), transcript);
}

#[test]
fn transcript_cwd_rewrite_preserves_other_bytes() {
    let f = Fixture::new();
    let source = f.root.join("old project");
    let target = f.root.join("new project");
    let old = serde_json::to_string(&source).unwrap();
    let new = serde_json::to_string(&target).unwrap();
    let raw = format!(
        "{{ \"message\": {old}, \"c\\u0077d\" : {old}, \"child\": {{\"cwd\":{old}}} }}\r\n\
         {{\"cwd\":{old}, invalid}}\n\
         {{\"cwd\":\"unrelated\", \"message\":\"escaped \\\"cwd\\\"\"}}\n\
         {{\"cwd\":{old}}}"
    );
    let expected = format!(
        "{{ \"message\": {old}, \"c\\u0077d\" : {new}, \"child\": {{\"cwd\":{new}}} }}\r\n\
         {{\"cwd\":{old}, invalid}}\n\
         {{\"cwd\":\"unrelated\", \"message\":\"escaped \\\"cwd\\\"\"}}\n\
         {{\"cwd\":{new}}}"
    );
    assert_eq!(
        rewrite_cwds(raw.as_bytes(), &source, &target, &f.locations.home),
        (expected.into_bytes(), 3)
    );
    let sibling = format!("{}-other", source.display());
    let raw = serde_json::to_vec(&json!({"cwd":sibling})).unwrap();
    assert_eq!(
        rewrite_cwds(&raw, &source, &target, &f.locations.home),
        (raw, 0)
    );
}

#[test]
fn existing_target_refusal_is_exact() {
    let f = Fixture::new();
    let source = f.root.join("old");
    let target = f.root.join("new");
    fs::create_dir(&source).unwrap();
    fs::create_dir(&target).unwrap();
    let error =
        validate_paths(&source, Some(&target), &f.root, &f.locations, true, false).unwrap_err();
    assert_eq!(
        error.to_string(),
        format!("target already exists: {}", target.display())
    );
    let error = filesystem::rename(&source, &target).unwrap_err();
    assert_eq!(
        error.to_string(),
        format!("target already exists: {}", target.display())
    );
}

struct Hooks;

impl UndoHooks for Hooks {
    fn check_apps(&mut self, owners: &[String]) -> Result<Vec<String>> {
        assert!(owners.is_empty());
        Ok(Vec::new())
    }
    fn discover_worktrees(&mut self, moved: &Path) -> Result<(PathBuf, Vec<PathBuf>)> {
        Ok((moved.to_owned(), Vec::new()))
    }
    fn repair_worktrees(&mut self, _repo: &Path, worktrees: &[PathBuf]) -> Result<()> {
        assert!(worktrees.is_empty());
        Ok(())
    }
}

#[test]
fn undo_restores_folder_transcripts_and_index() {
    let f = Fixture::new();
    let source = f.root.join("old");
    let target = f.root.join("new");
    f.create(&source.join("file"), "project file");
    let config = f.locations.home.join(".claude-team");
    let archived = f.locations.deck().join("archive").join(".claude");
    f.create(
        &f.locations.plugin().join("accounts.json"),
        serde_json::to_vec(&json!({"accounts":[{"id":"team-account","config_dir":config}]}))
            .unwrap(),
    );
    let old = config
        .join("projects")
        .join(encode_claude(&source))
        .join("abc.jsonl");
    let archive_old = archived
        .join("projects")
        .join(encode_claude(&source))
        .join("abc.jsonl.gz");
    let new = old
        .parent()
        .unwrap()
        .with_file_name(encode_claude(&target))
        .join("abc.jsonl");
    let archive_new = archive_old
        .parent()
        .unwrap()
        .with_file_name(encode_claude(&target))
        .join("abc.jsonl.gz");
    let original = serde_json::to_vec(&json!({"cwd":source, "message":source})).unwrap();
    f.create(&old, &original);
    let shared_old = old.with_file_name("alias.jsonl");
    let shared_new = new.with_file_name("alias.jsonl");
    fs::hard_link(&old, &shared_old).unwrap();
    let archived_original = {
        use std::io::Write;
        let mut gz = flate2::GzBuilder::new()
            .mtime(123)
            .write(Vec::new(), flate2::Compression::best());
        gz.write_all(&original).unwrap();
        gz.finish().unwrap()
    };
    f.create(&archive_old, &archived_original);
    for path in [&old, &archive_old] {
        fs::File::options()
            .write(true)
            .open(path)
            .unwrap()
            .set_modified(SystemTime::now() - Duration::from_secs(600))
            .unwrap();
    }
    let original_row = json!({"name":"old", "path":source, "last_used":123, "source":"hook"});
    f.create(
        &f.locations.index(),
        serde_json::to_vec(&json!({"root":f.root,"projects":[original_row]})).unwrap(),
    );

    let plan = plan_sessions(&source, &target, &f.locations).unwrap();
    assert_eq!(plan.chats[&old].1, "team-account");
    let folder = prepare_folder(&source, &target, &f.root, false).unwrap();
    let mut backup;
    {
        let _lock = lock_state(&f.locations, Duration::from_secs(1)).unwrap();
        let state = read_state(&f.locations).unwrap();
        backup = Backup::create(&f.locations, &source, &target, &state).unwrap();
        backup.snapshot_sessions(&plan).unwrap();
        backup
            .set_folder_state(FolderState::Pending("pending".into()))
            .unwrap();
        move_folder(
            &source,
            &target,
            &folder.entries,
            &folder.links,
            |_| Ok(()),
            |_| Ok(()),
        )
        .unwrap();
        backup.set_folder_state(FolderState::Done(true)).unwrap();
        update_registry(&f.locations, state, &source, &target).unwrap();
        backup.apply_sessions(&plan, &f.locations).unwrap();
        assert_eq!(log_move(&f.locations, &source, &target), None);
    }
    assert_eq!(
        serde_json::from_slice::<Value>(&fs::read(&new).unwrap()).unwrap(),
        json!({"cwd":target,"message":source})
    );
    assert!(archive_new.is_file());
    assert_eq!(
        &fs::read(&archive_new).unwrap()[4..8],
        &123_u32.to_le_bytes()
    );
    assert_eq!(
        filesystem::signature(&new).unwrap().inode,
        filesystem::signature(&shared_new).unwrap().inode
    );
    let edited = serde_json::to_vec(&json!({"cwd":target,"message":"post-move edit"})).unwrap();
    fs::write(&new, &edited).unwrap();
    fs::File::options()
        .write(true)
        .open(&new)
        .unwrap()
        .set_modified(SystemTime::now() - Duration::from_secs(600))
        .unwrap();
    let manifest: Value =
        serde_json::from_slice(&fs::read(backup.path.join("manifest.json")).unwrap()).unwrap();
    let saved = manifest["files"][old.to_string_lossy().as_ref()]["backup"]
        .as_str()
        .unwrap();
    let name = backup.path.file_name().unwrap().to_str().unwrap();
    let report = undo(&f.locations, name, &f.root, &mut Hooks).unwrap();
    assert_eq!(report.changed.len(), 4);
    assert_eq!(
        fs::read(backup.path.join(format!("before-undo-{saved}"))).unwrap(),
        edited
    );
    assert_eq!(
        filesystem::signature(&old).unwrap().inode,
        filesystem::signature(&shared_old).unwrap().inode
    );
    assert_eq!(fs::read(source.join("file")).unwrap(), b"project file");
    assert!(!target.exists() && !new.exists() && !archive_new.exists());
    assert_eq!(fs::read(old).unwrap(), original);
    assert_eq!(fs::read(archive_old).unwrap(), archived_original);
    assert_eq!(
        read_state(&f.locations).unwrap().projects,
        vec![original_row]
    );
    let journal = fs::read_to_string(f.locations.deck().join("moves.jsonl")).unwrap();
    let rows: Vec<Value> = journal
        .lines()
        .map(|l| serde_json::from_str(l).unwrap())
        .collect();
    assert_eq!(rows.len(), 2);
    assert_eq!(rows[0]["from"], json!(source));
    assert_eq!(rows[1]["from"], json!(target));
    assert!(rows[1]["at"].as_str().unwrap().ends_with("+00:00"));
    assert_eq!(
        undo(&f.locations, name, &f.root, &mut Hooks)
            .err()
            .unwrap()
            .to_string(),
        format!("move already undone: {name}")
    );
}

fn python_fixture(f: &Fixture, code: &str, args: &[&Path]) -> bool {
    let script = Path::new("C:/Users/Guts/Documents/Playground/frugal/plugin/hooks/projects.py");
    if !script.is_file() {
        return false;
    }
    let result = Command::new("python")
        .args(["-B", "-c", code])
        .arg(script)
        .args(args)
        .env("USERPROFILE", &f.locations.home)
        .env("HOME", &f.locations.home)
        .output();
    let output = match result {
        Err(error) if error.kind() == io::ErrorKind::NotFound => return false,
        other => other.unwrap(),
    };
    if output.status.code() == Some(9009) {
        return false;
    }
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    true
}

#[test]
fn python_undo_reads_rust_manifest() {
    let f = Fixture::new();
    let source = f.root.join("old");
    let target = f.root.join("new");
    f.create(&source.join("file"), "project file");
    let old = f
        .locations
        .home
        .join(".claude")
        .join("projects")
        .join(encode_claude(&source))
        .join("chat.jsonl");
    let raw = serde_json::to_vec(&json!({"cwd":source})).unwrap();
    f.create(&old, &raw);
    fs::File::options()
        .write(true)
        .open(&old)
        .unwrap()
        .set_modified(SystemTime::now() - Duration::from_secs(600))
        .unwrap();
    let folder = prepare_folder(&source, &target, &f.root, false).unwrap();
    let plan = plan_sessions(&source, &target, &f.locations).unwrap();
    let backup = {
        let _lock = lock_state(&f.locations, Duration::from_secs(1)).unwrap();
        let state = read_state(&f.locations).unwrap();
        let mut backup = Backup::create(&f.locations, &source, &target, &state).unwrap();
        backup.snapshot_sessions(&plan).unwrap();
        move_folder(
            &source,
            &target,
            &folder.entries,
            &folder.links,
            |_| Ok(()),
            |_| Ok(()),
        )
        .unwrap();
        backup.set_folder_state(FolderState::Done(true)).unwrap();
        update_registry(&f.locations, state, &source, &target).unwrap();
        backup.apply_sessions(&plan, &f.locations).unwrap();
        backup
    };
    let code = r#"
import importlib.util, sys
script, timestamp = sys.argv[1:]
spec = importlib.util.spec_from_file_location('projects', script)
projects = importlib.util.module_from_spec(spec)
spec.loader.exec_module(projects)
projects.undo(timestamp)
"#;
    if !python_fixture(&f, code, &[Path::new(backup.path.file_name().unwrap())]) {
        return;
    }
    assert_eq!(fs::read(old).unwrap(), raw);
    assert_eq!(fs::read(source.join("file")).unwrap(), b"project file");
    assert!(!target.exists());
}

#[test]
fn rust_undo_reads_python_manifest() {
    let f = Fixture::new();
    let source = f.root.join("old");
    let target = f.root.join("new");
    let time = timestamp().unwrap();
    let dir = f.locations.plugin().join("move-backups").join(&time);
    let old = f
        .locations
        .home
        .join(".claude")
        .join("projects")
        .join(encode_claude(&source))
        .join("chat.jsonl");
    let new = old
        .parent()
        .unwrap()
        .with_file_name(encode_claude(&target))
        .join("chat.jsonl");
    f.create(&new, serde_json::to_vec(&json!({"cwd":target})).unwrap());
    fs::File::options()
        .write(true)
        .open(&new)
        .unwrap()
        .set_modified(SystemTime::now() - Duration::from_secs(600))
        .unwrap();
    f.create(&target.join("file"), "project file");
    let code = r#"
import importlib.util, json, pathlib, sys
script, backup, source, target, old, new = sys.argv[1:]
spec = importlib.util.spec_from_file_location('projects', script)
projects = importlib.util.module_from_spec(spec)
spec.loader.exec_module(projects)
backup = pathlib.Path(backup)
backup.mkdir(parents=True)
saved = backup / 'file-0'
saved.write_bytes(json.dumps({'cwd': source}).encode())
inode = projects.copy_signature(pathlib.Path(new).lstat())[-2:]
projects.write_manifest(backup, {'from': source, 'to': target, 'files': {old: {
    'backup': 'file-0', 'sqlite': False, 'inode': inode}}, 'owners': [], 'index': [],
    'folder': True, 'applied': [old], 'renames': [['rename', str(pathlib.Path(old).parent),
    str(pathlib.Path(new).parent)]], 'links': [], 'worktrees': [source], 'journal': []})
"#;
    if !python_fixture(&f, code, &[&dir, &source, &target, &old, &new]) {
        return;
    }
    undo(&f.locations, &time, &f.root, &mut Hooks).unwrap();
    assert_eq!(
        serde_json::from_slice::<Value>(&fs::read(old).unwrap()).unwrap(),
        json!({"cwd":source})
    );
    assert_eq!(fs::read(source.join("file")).unwrap(), b"project file");
    assert!(!target.exists());
}
