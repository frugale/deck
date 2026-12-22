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


#[cfg(windows)]
#[test]
fn app_configs_match_python_and_undo() {
    use super::apps::AppPlan;
    use super::git::Worktrees;
    use crate::compat::under;
    use base64::Engine;
    use rusqlite::{params, Connection};
    use std::collections::BTreeMap;

    let mut f = Fixture::new();
    let source = f.root.join("old & café");
    let target = f.root.join("new & café");
    let roaming = f.root.join("roaming");
    let local = f.root.join("local");
    f.locations.appdata = Some(roaming.clone());
    f.locations.local_appdata = Some(local.clone());
    let home = &f.locations.home;
    let old = source.to_str().unwrap();
    let new = target.to_str().unwrap();
    let pretty = |value: Value| serde_json::to_vec_pretty(&value).unwrap();
    let mut text = Vec::new();
    let mut add = |path: PathBuf, before: Vec<u8>, after: Vec<u8>| {
        f.create(&path, &before);
        text.push((path, before, after));
    };

    for config in [
        home.join(".claude.json"),
        under(home, ".claude-team/.claude.json"),
    ] {
        add(
            config,
            pretty(json!({"projects":{(old):{"cwd":old}},"other":old})),
            pretty(json!({"projects":{(new):{"cwd":old}},"other":old})),
        );
    }
    add(
        f.locations.deck().join("settings.json"),
        pretty(
            json!({"mcpOn":{(old):["a"]},"mcpOff":{(old):["b"]},"autoPicks":{(format!("{}|team", old.to_lowercase())):["c"]},"other":old}),
        ),
        pretty(
            json!({"mcpOn":{(new.to_lowercase()):["a"]},"mcpOff":{(new.to_lowercase()):["b"]},
            "autoPicks":{(format!("{}|team", new.to_lowercase())):["c"]},"other":old}),
        ),
    );
    let old_xml = old.replace('&', "&amp;");
    let new_xml = new.replace('&', "&amp;");
    for path in [
        under(&roaming, "JetBrains/Idea/options/recentProjects.xml"),
        under(&roaming, "JetBrains/Idea/options/trusted-paths.xml"),
        under(&roaming, "JetBrains/Rider/options/recentSolutions.xml"),
        under(&source, ".idea/project.xml"),
    ] {
        add(path,
            format!(r#"<?xml version="1.0" encoding="utf-8"?><application><!--keep--><?pi keep?><option path="{old_xml}"/><entry><![CDATA[{old}]]></entry></application>"#).into_bytes(),
            format!("<?xml version='1.0' encoding='utf-8'?>\n<application><!--keep--><?pi keep?><option path=\"{new_xml}\" /><entry>{new_xml}</entry></application>").into_bytes());
    }
    for name in ["Antigravity", "Code", "Cursor"] {
        for path in [
            "globalStorage/storage.json",
            "workspaceStorage/123/workspace.json",
        ] {
            add(
                under(&roaming.join(name).join("User"), path),
                pretty(json!({"folder":old})),
                pretty(json!({"folder":new})),
            );
        }
    }
    add(
        under(home, ".codex/.codex-global-state.json"),
        pretty(json!({"projects":[old], (old): true})),
        pretty(json!({"projects":[new], (new): true})),
    );
    add(
        under(home, ".codex/sessions/2026/example.jsonl"),
        format!("{}\r\n", json!({"cwd":old,"message":old})).into_bytes(),
        format!(
            "{{\"cwd\":{},\"message\":{}}}\r\n",
            super::sessions::ascii_json(new),
            json!(old)
        )
        .into_bytes(),
    );
    let encode = |s: &str| {
        b"\xff\xfe"
            .iter()
            .copied()
            .chain(s.encode_utf16().flat_map(u16::to_le_bytes))
            .collect()
    };
    let studio = |path: &str| {
        format!(
        "<?xml version=\"1.0\" encoding=\"utf-16\"?>\n<root><setting name=\"CodeContainers.Offline\"><value>{}</value></setting><other>{old_xml}</other></root>",
        serde_json::to_string(path).unwrap().replace('&', "&amp;")
    )
    };
    add(
        under(
            &local,
            "Microsoft/VisualStudio/16.0_test/ApplicationPrivateSettings.xml",
        ),
        encode(&studio(old)),
        encode(&studio(new)),
    );
    let git_config = |path: &str| {
        format!(
            "[safe]\n\tdirectory = {} # keep\n",
            serde_json::to_string(path).unwrap()
        )
    };
    add(
        home.join(".gitconfig"),
        git_config(old).into_bytes(),
        git_config(new).into_bytes(),
    );
    add(
        under(&roaming, "OtherTool/prefs.ini"),
        format!("folder=\"{old}\"\n").into_bytes(),
        format!("folder=\"{new}\"\n").into_bytes(),
    );
    add(
        under(&roaming, "OtherTool/paths.json"),
        serde_json::to_vec(&json!({"path":old})).unwrap(),
        serde_json::to_vec(&json!({"path":new})).unwrap(),
    );

    let mut databases = Vec::new();
    let mut database = |path: PathBuf, schema: &str, rows: Vec<(&str, &str, bool, bool)>| {
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        let db = Connection::open(&path).unwrap();
        db.execute_batch(schema).unwrap();
        for (insert, value, blob, _) in &rows {
            if *blob {
                db.execute(insert, params![value.as_bytes()]).unwrap();
            } else {
                db.execute(insert, params![value]).unwrap();
            }
        }
        databases.push(path);
    };
    database(
        f.locations.deck().join("deck.db"),
        "CREATE TABLE sessions(cwd TEXT, other TEXT);",
        vec![("INSERT INTO sessions VALUES (?1,?1)", old, false, true)],
    );
    for name in ["Antigravity", "Code", "Cursor"] {
        database(
            under(&roaming.join(name), "User/globalStorage/state.vscdb"),
            "CREATE TABLE ItemTable(key TEXT,value BLOB);",
            vec![("INSERT INTO ItemTable VALUES('folder',?1)", old, true, true)],
        );
    }
    database(
        under(home, ".codex/state_5.sqlite"),
        "CREATE TABLE threads(cwd TEXT, other BLOB);",
        vec![("INSERT INTO threads VALUES (?1,?1)", old, false, true)],
    );
    database(
        under(&roaming, "ModrinthApp/app.db"),
        "CREATE TABLE instances(path TEXT, details TEXT);",
        vec![("INSERT INTO instances VALUES (?1,?1)", old, false, true)],
    );
    database(
        under(&roaming, "OtherTool/settings.db"),
        "CREATE TABLE saved(path TEXT);",
        vec![("INSERT INTO saved VALUES (?1)", old, false, true)],
    );

    let registry = under(
        &local,
        "Microsoft/VisualStudio/16.0_test/privateregistry.bin",
    );
    f.create(&registry, encode(&format!("\0{old}\0")));
    let github = under(
        &roaming,
        "GitHub Desktop/IndexedDB/repositories.leveldb/000001.log",
    );
    f.create(&github, format!("\0{old}\0"));

    let oracle_script = r#"
import base64, importlib.util, json, os, pathlib, sys
file, source, target = sys.argv[1:]
spec = importlib.util.spec_from_file_location('projects', file)
module = importlib.util.module_from_spec(spec)
spec.loader.exec_module(module)
plan = module.Migration(pathlib.Path(source), pathlib.Path(target))
plan.plan({})
text, sql = {}, {}
for file, (sig, content, sqlite) in plan.files.items():
    if sqlite:
        detail = []
        for statement, parameters, rows in content:
            detail.append([parameters[-1].decode() if isinstance(parameters[-1], bytes) else parameters[-1],
                           parameters[-2].decode() if isinstance(parameters[-2], bytes) else parameters[-2],
                           rows, isinstance(parameters[-1], bytes)])
        sql[str(file)] = detail
    else:
        text[str(file)] = base64.b64encode(content).decode()
print(json.dumps(dict(text=text, sql=sql, updates=list(plan.updates.values()), skipped=plan.skipped,
                      manual=plan.manual)))
"#;
    let plugin = Path::new("C:/Users/Guts/Documents/Playground/frugal/plugin/hooks/projects.py");
    let oracle = match Command::new("python")
        .args(["-B", "-c", oracle_script])
        .arg(plugin)
        .arg(&source)
        .arg(&target)
        .env("HOME", home)
        .env("USERPROFILE", home)
        .env("APPDATA", &roaming)
        .env("LOCALAPPDATA", &local)
        .env("GIT_CONFIG_NOSYSTEM", "1")
        .output()
    {
        Ok(result) if plugin.is_file() => {
            assert!(
                result.status.success(),
                "{}",
                String::from_utf8_lossy(&result.stderr)
            );
            Some(serde_json::from_slice::<Value>(&result.stdout).unwrap())
        }
        Ok(_) => None,
        Err(error) if error.kind() == io::ErrorKind::NotFound => None,
        Err(error) => panic!("{error}"),
    };

    let mut plan = AppPlan::plan(&source, &target, &f.locations, &BTreeMap::new()).unwrap();
    assert_eq!(plan.edits.len(), text.len() + databases.len());
    assert!(plan
        .manual
        .iter()
        .any(|entry| entry["why"] == "paths in instances.details"));
    if let Some(oracle) = &oracle {
        assert_eq!(json!(plan.manual), oracle["manual"]);
        assert_eq!(json!(plan.report_skips()), oracle["skipped"]);
        let indexed = |entries: &[Value]| {
            entries
                .iter()
                .map(|entry| {
                    let mut entry = entry.clone();
                    entry["files"]
                        .as_array_mut()
                        .unwrap()
                        .sort_by_key(Value::to_string);
                    (format!("{}/{}", entry["app"], entry["how"]), entry)
                })
                .collect::<BTreeMap<_, _>>()
        };
        assert_eq!(
            indexed(&plan.updates),
            indexed(oracle["updates"].as_array().unwrap())
        );
    }

    let state = read_state(&f.locations).unwrap();
    let mut backup = Backup::create(&f.locations, &source, &target, &state).unwrap();
    let worktrees = Worktrees::discover(&source, home, &mut Vec::new()).unwrap();
    backup
        .snapshot_apps(&plan, &worktrees, &f.locations)
        .unwrap();
    filesystem::rename(&source, &target).unwrap();
    backup.set_folder_state(FolderState::Done(true)).unwrap();
    let mut items = Vec::new();
    backup
        .apply_apps(&mut plan, &f.locations, &mut items)
        .unwrap();
    assert_eq!(items.len(), plan.edits.len());
    for (path, _, expected) in &text {
        let actual = fs::read(relocated(path, &source, &target)).unwrap();
        assert_eq!(&actual, expected, "{}", path.display());
        if let Some(oracle) = &oracle {
            let original = oracle["text"][path.to_str().unwrap()].as_str().unwrap();
            assert_eq!(
                actual,
                base64::engine::general_purpose::STANDARD
                    .decode(original)
                    .unwrap(),
                "{}",
                path.display()
            );
        }
    }
    let read = |path: &Path| {
        let table = match path.file_name().unwrap().to_str().unwrap() {
            "deck.db" => "sessions",
            "state.vscdb" => "ItemTable",
            "state_5.sqlite" => "threads",
            "app.db" => "instances",
            _ => "saved",
        };
        let column = match table {
            "ItemTable" => "value",
            "instances" | "saved" => "path",
            _ => "cwd",
        };
        let db = Connection::open(path).unwrap();
        let (value, storage): (String, String) = db
            .query_row(
                &format!("SELECT CAST({column} AS TEXT),typeof({column}) FROM {table}"),
                [],
                |row| Ok((row.get(0)?, row.get(1)?)),
            )
            .unwrap();
        if matches!(table, "threads" | "sessions" | "instances") {
            let other = if table == "instances" {
                "details"
            } else {
                "other"
            };
            let remaining: String = db
                .query_row(&format!("SELECT {other} FROM {table}"), [], |row| {
                    row.get(0)
                })
                .unwrap();
            assert_eq!(remaining, old);
        }
        (value, storage == "blob")
    };
    for path in &databases {
        let (actual, blob) = read(path);
        assert_eq!(actual, new);
        if let Some(oracle) = &oracle {
            let detail = &oracle["sql"][path.to_str().unwrap()][0];
            assert_eq!(detail, &json!([old, actual, 1, blob]));
        }
    }
    let stamp = backup.path.file_name().unwrap().to_str().unwrap();
    // Use the normal undo path with a deterministic process list.
    undo(&f.locations, stamp, &f.root, &mut ConfigUndo).unwrap();
    assert!(source.is_dir());
    assert!(!target.exists());
    for (path, original, _) in &text {
        assert_eq!(&fs::read(path).unwrap(), original, "{}", path.display());
    }
    for path in &databases {
        assert_eq!(read(path).0, old);
    }
}

#[cfg(windows)]
#[test]
fn app_git_repairs_external_worktree_and_undoes_new_safe_directory() {
    use super::apps::AppPlan;
    use super::git::Worktrees;
    let f = Fixture::new();
    let source = f.root.join("old");
    let target = f.root.join("new");
    let linked = f.root.join("linked");
    fs::create_dir(&source).unwrap();
    let git = |args: &[&str]| {
        let output = Command::new("git")
            .arg("-C")
            .arg(&source)
            .env("GIT_CONFIG_NOSYSTEM", "1")
            .env("GIT_CONFIG_GLOBAL", f.root.join("empty-gitconfig"))
            .args(args)
            .output()
            .unwrap();
        assert!(
            output.status.success(),
            "{}",
            String::from_utf8_lossy(&output.stderr)
        );
    };
    git(&["init", "-q"]);
    git(&[
        "-c",
        "user.email=test@example.com",
        "-c",
        "user.name=Test",
        "commit",
        "-qm",
        "initial",
        "--allow-empty",
    ]);
    git(&["worktree", "add", "-qb", "linked", linked.to_str().unwrap()]);
    let home = &f.locations.home;
    let mut blockers = Vec::new();
    let worktrees = Worktrees::discover(&source, home, &mut blockers).unwrap();
    assert!(blockers.is_empty());
    assert_eq!(worktrees.paths, vec![linked.clone()]);
    let mut plan = AppPlan::plan(&source, &target, &f.locations, &Default::default()).unwrap();
    let mut backup = Backup::create(
        &f.locations,
        &source,
        &target,
        &read_state(&f.locations).unwrap(),
    )
    .unwrap();
    let refs = backup
        .snapshot_apps(&plan, &worktrees, &f.locations)
        .unwrap();
    assert_eq!(refs.len(), 2);
    let original = fs::read_to_string(linked.join(".git")).unwrap();
    filesystem::rename(&source, &target).unwrap();
    backup.set_folder_state(FolderState::Done(true)).unwrap();
    let mut items = Vec::new();
    backup
        .apply_apps(&mut plan, &f.locations, &mut items)
        .unwrap();
    let fixed = backup
        .repair_apps_worktrees(&worktrees, &refs, &mut items)
        .unwrap();
    assert_eq!(fixed, vec![linked.clone()]);
    assert!(fs::read_to_string(linked.join(".git"))
        .unwrap()
        .contains(&target.to_string_lossy().replace('\\', "/")));
    let safe = fs::read_to_string(home.join(".gitconfig")).unwrap();
    assert!(safe.contains(&target.to_string_lossy().replace('\\', "/")));
    let stamp = backup.path.file_name().unwrap().to_str().unwrap();
    let report = undo(
        &f.locations,
        stamp,
        &f.root,
        &mut super::restart::NativeUndoHooks { home },
    )
    .unwrap();
    assert_eq!(report.repaired_worktrees, vec![linked.clone()]);
    assert_eq!(fs::read_to_string(linked.join(".git")).unwrap(), original);
    assert!(!home.join(".gitconfig").exists());
}

#[cfg(windows)]
struct ConfigUndo;

#[cfg(windows)]
impl UndoHooks for ConfigUndo {
    fn check_apps(&mut self, _: &[String]) -> Result<Vec<String>> {
        Ok(Vec::new())
    }
    fn discover_worktrees(&mut self, _: &Path) -> Result<(PathBuf, Vec<PathBuf>)> {
        unreachable!()
    }
    fn repair_worktrees(&mut self, repo: &Path, worktrees: &[PathBuf]) -> Result<()> {
        super::git::repair_worktrees(repo, worktrees)
    }
}

#[test]
fn app_restart_metadata_and_rewritten_arguments() {
    super::restart::test_rewrite();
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
