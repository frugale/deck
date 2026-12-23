use super::backup::{undo, Backup, FolderState, UndoHooks};
use super::filesystem::{
    cleanup_source, copy_across_drives, create_link, linked, move_folder, recreated_links, Scratch,
};
use super::registry::{lock_state, log_move, read_state, timestamp, update_registry, State};
use super::sessions::{encode_claude, plan_sessions, rewrite_cwds};
use super::*;
use serde_json::{json, Value};
use std::process::Command;
use std::sync::{Arc, Mutex};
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

struct ConfigUndo;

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

fn coordinated_fixture(f: &Fixture, source: &Path) -> (PathBuf, PathBuf, PathBuf, Vec<u8>) {
    let files = source.join("file.txt");
    f.create(&files, "project contents");
    let sessions = f.locations.home.join(".claude").join("projects");
    let transcript = sessions.join(encode_claude(source)).join("session.jsonl");
    let contents = format!("{}\n", json!({"cwd": source, "message": "preserve this"})).into_bytes();
    f.create(&transcript, &contents);
    fs::File::options()
        .write(true)
        .open(&transcript)
        .unwrap()
        .set_times(fs::FileTimes::new().set_modified(SystemTime::now() - Duration::from_secs(600)))
        .unwrap();
    f.create(&transcript.with_file_name("other.jsonl"), "{}\n");
    f.create(&transcript.with_file_name("metadata.txt"), "unchanged");
    let settings = f.locations.deck().join("settings.json");
    f.create(
        &settings,
        json!({"mcpOn": {source.to_str().unwrap(): true}}).to_string(),
    );
    let database = f.locations.deck().join("deck.db");
    let db = rusqlite::Connection::open(&database).unwrap();
    db.execute("CREATE TABLE sessions(cwd TEXT)", []).unwrap();
    db.execute(
        "INSERT INTO sessions VALUES (?1)",
        [source.to_str().unwrap()],
    )
    .unwrap();
    f.create(
        &f.locations.index(),
        json!({
            "root": f.locations.default_root(),
            "projects": [
                {"name": "Project", "path": source, "last_used": 42, "source": "created"},
                {"name": "Nested", "path": source.join("child"), "last_used": 43, "source": "scan"}
            ]
        })
        .to_string(),
    );
    (transcript, settings, database, contents)
}

#[test]
fn coordinated_dry_run_matches_python() {
    // The plugin checkout exists only on the dev machine; CI has no projects.py to compare with.
    if !Path::new("C:/Users/Guts/Documents/Playground/frugal/plugin/hooks/projects.py").is_file() {
        return;
    }
    let f = Fixture::new();
    let source = f.locations.home.join("Project");
    let target = f.root.join("new").join("Project");
    let (transcript, _, _, contents) = coordinated_fixture(&f, &source);
    // A nested project file is outside the Restart Manager resource probe.
    fs::create_dir(source.join("child")).unwrap();
    filesystem::rename(&source.join("file.txt"), &source.join("child/file.txt")).unwrap();
    #[cfg(windows)]
    create_link(&source.join("alias"), &source, true, true, &source).unwrap();
    let mut progress = Vec::new();
    let rust = run(
        MoveRequest {
            locations: &f.locations,
            path: &source,
            to: Some(&target),
            cwd: &f.root,
            from_deck: true,
            close_apps: &[],
            reopen: false,
            conflict: ConflictMode::default(),
            group_folders: None,
        },
        true,
        |step| progress.push((step.done, step.total)),
    )
    .unwrap();
    let stamp = Path::new(rust["backup"].as_str().unwrap())
        .file_name()
        .unwrap();
    // Freeze the Python report's timestamp to the timestamp generated by Rust.
    let oracle = Command::new("python")
        .args([
            "-B",
            "-c",
            r#"
import importlib.util, json, os, sys
from datetime import datetime
file, source, target, stamp = sys.argv[1:]
spec = importlib.util.spec_from_file_location('projects', file)
module = importlib.util.module_from_spec(spec)
spec.loader.exec_module(module)
fixed = datetime.strptime(stamp, '%Y%m%dT%H%M%S%fZ')
class FixedDateTime(datetime):
    @classmethod
    def now(cls, tz=None):
        return fixed.replace(tzinfo=tz)
module.datetime = FixedDateTime
module.process_list = lambda: {int(pid): name for pid, name in json.loads(os.environ['MOVE_TEST_PROCESSES']).items()}
module.print_move(module.move(source, target, dry_run=True, from_deck=True), True)
"#,
        ])
        .arg("C:/Users/Guts/Documents/Playground/frugal/plugin/hooks/projects.py")
        .arg(&source)
        .arg(&target)
        .arg(stamp)
        .env("HOME", &f.locations.home)
        .env("USERPROFILE", &f.locations.home)
        .env("APPDATA", f.locations.home.join("AppData/Roaming"))
        .env("LOCALAPPDATA", f.locations.home.join("AppData/Local"))
        .env("PYTHONIOENCODING", "utf-8")
        .env(
            "MOVE_TEST_PROCESSES",
            serde_json::to_string(&restart::process_list().unwrap()).unwrap(),
        )
        .current_dir(&f.root)
        .output()
        .unwrap();
    assert!(
        oracle.status.success(),
        "{}",
        String::from_utf8_lossy(&oracle.stderr)
    );
    let python: Value = serde_json::from_slice(&oracle.stdout).unwrap();
    // The Python engine does not count the source files.
    let mut rust = rust;
    assert!(rust.as_object_mut().unwrap().remove("source_files").is_some());
    assert_eq!(rust, python);
    assert_eq!(progress, [(0, 1), (1, 1)]);
    assert_eq!(fs::read(transcript).unwrap(), contents);
    assert!(!lexists(&target));
    assert!(!lexists(&f.locations.plugin().join("move-backups")));
}

#[test]
fn coordinated_move_and_undo_round_trip() {
    let f = Fixture::new();
    let source = f.locations.home.join("Project");
    let target = f.root.join("new").join("Project");
    let (transcript, settings, database, contents) = coordinated_fixture(&f, &source);
    let original_index = read_state(&f.locations).unwrap();
    let original_settings = fs::read(&settings).unwrap();
    #[cfg(windows)]
    create_link(&source.join("alias"), &source, true, true, &source).unwrap();
    let read_cwd = || {
        rusqlite::Connection::open(&database)
            .unwrap()
            .query_row("SELECT cwd FROM sessions", [], |row| {
                row.get::<_, String>(0)
            })
            .unwrap()
    };
    let mut progress = Vec::new();
    let result = run(
        MoveRequest {
            locations: &f.locations,
            path: &source,
            to: Some(&target),
            cwd: &f.root,
            from_deck: true,
            close_apps: &[],
            reopen: false,
            conflict: ConflictMode::default(),
            group_folders: None,
        },
        false,
        |step| progress.push((step.done, step.total)),
    )
    .unwrap();
    assert_eq!(result["ok"], true, "{result:#}");
    assert_eq!(result["rolled_back"], false);
    assert_eq!(progress, (0..=8).map(|step| (step, 8)).collect::<Vec<_>>());
    assert!(!lexists(&source));
    assert_eq!(
        fs::read_to_string(target.join("file.txt")).unwrap(),
        "project contents"
    );
    #[cfg(windows)]
    assert_eq!(resolve(&target.join("alias")).unwrap(), target);
    assert_eq!(read_cwd(), target.to_str().unwrap());
    let moved = transcript
        .parent()
        .unwrap()
        .with_file_name(encode_claude(&target))
        .join("session.jsonl");
    let line: Value = serde_json::from_slice(&fs::read(moved).unwrap()).unwrap();
    assert_eq!(line["cwd"], json!(target));
    assert!(fs::read_to_string(f.locations.deck().join("moves.jsonl"))
        .unwrap()
        .contains("Project"));
    let stamp = Path::new(result["backup"].as_str().unwrap())
        .file_name()
        .unwrap()
        .to_str()
        .unwrap();
    // The fixture does not own the desktop applications checked by the native hooks.
    let report = undo(&f.locations, stamp, &f.root, &mut ConfigUndo).unwrap();
    assert_eq!(report.from, target);
    assert_eq!(report.to, source);
    assert!(!lexists(&target));
    assert_eq!(
        fs::read_to_string(source.join("file.txt")).unwrap(),
        "project contents"
    );
    #[cfg(windows)]
    assert_eq!(resolve(&source.join("alias")).unwrap(), source);
    assert_eq!(read_cwd(), source.to_str().unwrap());
    assert_eq!(fs::read(settings).unwrap(), original_settings);
    assert_eq!(fs::read(transcript).unwrap(), contents);
    assert_eq!(
        read_state(&f.locations).unwrap().projects,
        original_index.projects
    );
}

#[test]
fn move_and_undo_report_cross_volume_file_progress() {
    let f = Fixture::new();
    let source = f.locations.home.join("old");
    let target = f.locations.home.join("new");
    f.create(&source.join("first.txt"), "first");
    f.create(&source.join("nested/second.txt"), "second");
    f.create(&source.join("nested/third.txt"), "third");
    fs::create_dir(source.join("empty")).unwrap();

    let mut moved = Vec::new();
    filesystem::FORCE_COPY.with(|force| force.set(true));
    let result = run(planned_move(&f, &source, &target), false, |step| {
        moved.push(step)
    })
    .unwrap();
    assert_eq!(result["ok"], true, "{result:#}");
    assert!(!lexists(&source));
    assert_eq!(fs::read(target.join("nested/third.txt")).unwrap(), b"third");
    let time = Path::new(result["backup"].as_str().unwrap())
        .file_name()
        .unwrap()
        .to_str()
        .unwrap();

    let mut undone = Vec::new();
    filesystem::FORCE_COPY.with(|force| force.set(true));
    let result = backup::reverse(
        planned_move(&f, &target, &source),
        &target,
        &source,
        time,
        false,
        |step| undone.push(step),
        &Arc::new(Job::new()),
    )
    .unwrap();
    assert_eq!(result["ok"], true, "{result:#}");
    assert!(!lexists(&target));
    assert_eq!(fs::read(source.join("nested/third.txt")).unwrap(), b"third");

    for (reports, steps, publish_step) in [(moved, 8, 2), (undone, 1, 0)] {
        assert_eq!(reports[0].percent, 0);
        assert_eq!(
            json!(reports.last().unwrap()),
            json!({"done": steps, "total": steps, "percent": 100, "files": null})
        );
        assert!(reports[..reports.len() - 1]
            .iter()
            .all(|event| event.percent < 100));
        assert!(reports
            .windows(2)
            .all(|events| events[0].percent <= events[1].percent));
        for (stage, name, percent) in [
            (FileStage::Copy, "copy", 47),
            (FileStage::Check, "check", 90),
        ] {
            let completed = reports
                .iter()
                .rfind(|event| event.files.is_some_and(|files| files.stage == stage))
                .unwrap();
            assert_eq!(
                json!(completed),
                json!({
                    "done": publish_step, "total": steps, "percent": percent,
                    "files": {"stage": name, "done": 3, "total": 3}
                })
            );
        }
    }
}

#[test]
fn move_progress_throttle_keeps_boundaries() {
    let mut reports = Vec::new();
    let mut emit = |event| reports.push(event);
    let mut progress = Progress::new(8, &mut emit);
    // Keep the clock inside the interval even if the test thread is preempted.
    let recent = Instant::now() + Duration::from_secs(60);
    progress.files(FileStage::Copy, 0, 3);
    progress.sent = recent;
    progress.files(FileStage::Copy, 1, 3);
    progress.files(FileStage::Copy, 2, 3);
    progress.files(FileStage::Copy, 3, 3);
    progress.sent = recent;
    progress.files(FileStage::Check, 0, 3);
    progress.sent = Instant::now() - Progress::INTERVAL;
    progress.files(FileStage::Check, 1, 3);
    progress.sent = recent;
    progress.files(FileStage::Check, 2, 3);
    progress.files(FileStage::Check, 3, 3);
    progress.sent = recent;
    progress.clear_files();
    progress.sent = recent;
    progress.advance(92);
    progress.sent = recent;
    progress.advance(100);

    assert_eq!(
        reports
            .iter()
            .map(|event| (
                event.done,
                event.files.map(|files| (files.stage, files.done))
            ))
            .collect::<Vec<_>>(),
        [
            (0, None),
            (0, Some((FileStage::Copy, 0))),
            (0, Some((FileStage::Copy, 3))),
            (0, Some((FileStage::Check, 0))),
            (0, Some((FileStage::Check, 1))),
            (0, Some((FileStage::Check, 3))),
            (0, None),
            (1, None),
            (2, None),
        ]
    );
    assert_eq!(reports.last().unwrap().percent, 100);
}

#[test]
fn coordinated_move_rolls_back_after_late_failure() {
    let f = Fixture::new();
    let source = f.locations.home.join("Project");
    let target = f.root.join("new").join("Project");
    let (transcript, settings, database, contents) = coordinated_fixture(&f, &source);
    let index = fs::read(f.locations.index()).unwrap();
    let settings_before = fs::read(&settings).unwrap();
    let occupied = transcript
        .parent()
        .unwrap()
        .with_file_name(encode_claude(&target));
    let result = run(
        MoveRequest {
            locations: &f.locations,
            path: &source,
            to: Some(&target),
            cwd: &f.root,
            from_deck: true,
            close_apps: &[],
            reopen: false,
            conflict: ConflictMode::default(),
            group_folders: None,
        },
        false,
        |step| {
            if step.done == 5 {
                f.create(&occupied.join("keep.txt"), "created concurrently");
            }
        },
    )
    .unwrap();
    assert_eq!(result["ok"], false, "{result:#}");
    assert_eq!(result["rolled_back"], true, "{result:#}");
    assert_eq!(
        fs::read(occupied.join("keep.txt")).unwrap(),
        b"created concurrently"
    );
    assert_eq!(fs::read(transcript).unwrap(), contents);
    assert_eq!(fs::read(settings).unwrap(), settings_before);
    assert_eq!(fs::read(f.locations.index()).unwrap(), index);
    assert!(source.join("file.txt").is_file());
    assert!(!lexists(target.parent().unwrap()));
    let cwd: String = rusqlite::Connection::open(database)
        .unwrap()
        .query_row("SELECT cwd FROM sessions", [], |row| row.get(0))
        .unwrap();
    assert_eq!(cwd, source.to_str().unwrap());
    let manifest: Value = serde_json::from_slice(
        &fs::read(Path::new(result["backup"].as_str().unwrap()).join("manifest.json")).unwrap(),
    )
    .unwrap();
    assert_eq!(manifest["undone"], true);
}

#[test]
fn remove_copied_preserves_concurrent_destination_changes() {
    let f = Fixture::new();
    let source = f.root.join("source");
    let target = f.root.join("target");
    for name in ["untouched", "modified"] {
        f.create(&source.join("directory").join(name), "original");
    }
    let original = filesystem::tree(&source, None).unwrap();
    copy_across_drives(&source, &target, &original, &Default::default()).unwrap();
    let copied = filesystem::tree(&target, None).unwrap();
    f.create(&target.join("directory/modified"), "changed");
    f.create(&target.join("other/file"), "added");
    let skipped = filesystem::remove_copied(&target, &copied);
    assert!(!lexists(&target.join("directory/untouched")));
    assert_eq!(
        fs::read(target.join("directory/modified")).unwrap(),
        b"changed"
    );
    assert_eq!(fs::read(target.join("other/file")).unwrap(), b"added");
    assert!(skipped
        .iter()
        .any(|message| message.ends_with("it was not part of the copy")));
}

fn planned_move<'a>(f: &'a Fixture, source: &'a Path, target: &'a Path) -> MoveRequest<'a> {
    MoveRequest {
        locations: &f.locations,
        path: source,
        to: Some(target),
        cwd: &f.root,
        from_deck: true,
        close_apps: &[],
        reopen: false,
        conflict: ConflictMode::Refuse,
        group_folders: None,
    }
}

#[test]
fn merge_keeps_both_names_and_reverse_restores_destination() {
    let f = Fixture::new();
    let source = f.locations.home.join("old");
    let target = f.locations.home.join("new");
    f.create(&source.join("nested/report.md"), "source");
    f.create(&source.join("nested/report (2).md"), "source (2)");
    f.create(&target.join("nested/report.md"), "destination");
    f.create(&target.join("existing"), "destination only");
    fs::create_dir(target.join("empty")).unwrap();
    let request = || MoveRequest {
        conflict: ConflictMode::Merge,
        ..planned_move(&f, &source, &target)
    };
    let dry = run(planned_move(&f, &source, &target), true, |_| {}).unwrap();
    assert_eq!(
        dry["error"],
        format!("target already exists: {}", target.display())
    );
    assert_eq!(dry["destination"]["files"], 2);
    assert_eq!(dry["destination"]["folders"], 2);
    assert_eq!(dry["destination"]["merge"]["files_clashing"], 1);
    assert_eq!(dry["destination"]["replace"]["files_replaced"], 2);
    assert_eq!(dry["destination"]["separate"]["files_clashing"], 0);
    let original = filesystem::tree(&target, None).unwrap();
    let moved = run(request(), false, |_| {}).unwrap();
    assert_eq!(moved["ok"], true, "{moved:#}");
    assert!(!source.exists());
    assert_eq!(
        fs::read(target.join("nested/report.md")).unwrap(),
        b"destination"
    );
    assert_eq!(
        fs::read(target.join("nested/report (2).md")).unwrap(),
        b"source (2)"
    );
    assert_eq!(
        fs::read(target.join("nested/report (3).md")).unwrap(),
        b"source"
    );
    let before_undo = run(planned_move(&f, &target, &source), true, |_| {}).unwrap();
    assert_eq!(before_undo["blockers"], json!([]), "{before_undo:#}");
    assert_eq!(before_undo["source_files"], 4, "{before_undo:#}");
    let undone = run(planned_move(&f, &target, &source), false, |_| {}).unwrap();
    assert_eq!(undone["ok"], true, "{undone:#}");
    assert_eq!(
        fs::read(source.join("nested/report.md")).unwrap(),
        b"source"
    );
    let restored = filesystem::tree(&target, None).unwrap();
    assert_eq!(
        restored.keys().collect::<Vec<_>>(),
        original.keys().collect::<Vec<_>>()
    );
    for (path, before) in original {
        assert!(before.same_content_metadata(&restored[&path]));
        assert_eq!(before.inode, restored[&path].inode);
    }
    assert_eq!(
        fs::read(target.join("nested/report.md")).unwrap(),
        b"destination"
    );
}

#[test]
fn replace_backs_up_destination_and_undo_restores_it() {
    let f = Fixture::new();
    let source = f.locations.home.join("old");
    let target = f.locations.home.join("new");
    f.create(&source.join("common.txt"), "original source");
    f.create(&target.join("common.txt"), "original destination");
    f.create(&target.join("extra/saved"), "saved");
    let moved = run(
        MoveRequest {
            conflict: ConflictMode::Replace,
            ..planned_move(&f, &source, &target)
        },
        false,
        |_| {},
    )
    .unwrap();
    assert_eq!(moved["ok"], true, "{moved:#}");
    let backup = Path::new(moved["backup"].as_str().unwrap());
    assert_eq!(
        fs::read(backup.join("destination/extra/saved")).unwrap(),
        b"saved"
    );
    assert_eq!(
        fs::read(target.join("common.txt")).unwrap(),
        b"original source"
    );
    assert!(!target.join("extra").exists());
    let time = backup.file_name().unwrap().to_str().unwrap();
    undo(&f.locations, time, &f.root, &mut Hooks).unwrap();
    assert_eq!(
        fs::read(source.join("common.txt")).unwrap(),
        b"original source"
    );
    assert_eq!(
        fs::read(target.join("common.txt")).unwrap(),
        b"original destination"
    );
    assert_eq!(fs::read(target.join("extra/saved")).unwrap(), b"saved");
}

#[test]
fn separate_uses_the_first_free_project_folder_in_the_destination() {
    let f = Fixture::new();
    let source = f.locations.home.join("Project");
    let target = f.locations.home.join("Shared");
    f.create(&source.join("project"), "moved");
    f.create(&target.join("Project/other"), "keep");
    let expected = target.join("Project (2)");
    let request = || MoveRequest {
        conflict: ConflictMode::Separate,
        ..planned_move(&f, &source, &target)
    };
    let dry = run(request(), true, |_| {}).unwrap();
    assert_eq!(dry["to"], json!(expected));
    assert!(!expected.exists());
    let moved = run(request(), false, |_| {}).unwrap();
    assert_eq!(moved["ok"], true, "{moved:#}");
    assert_eq!(fs::read(expected.join("project")).unwrap(), b"moved");
    assert_eq!(fs::read(target.join("Project/other")).unwrap(), b"keep");
}

fn group_folder_fixture(move_files: bool) {
    let f = Fixture::new();
    let source = f.locations.home.join("old");
    let target = f.locations.home.join("new");
    f.create(&source.join("Dept/Team/report.txt"), "team files");
    f.create(&source.join("Dept/shared.txt"), "workspace files");
    let database = f.locations.deck().join("deck.db");
    fs::create_dir_all(database.parent().unwrap()).unwrap();
    let db = rusqlite::Connection::open(&database).unwrap();
    db.execute_batch("CREATE TABLE sessions (id TEXT PRIMARY KEY, cwd TEXT);
        CREATE TABLE group_workspace (name TEXT PRIMARY KEY COLLATE NOCASE, workspace TEXT);
        CREATE TABLE group_parent (name TEXT PRIMARY KEY COLLATE NOCASE, parent TEXT);
        CREATE TABLE project_meta (kind TEXT, name TEXT COLLATE NOCASE, folder TEXT,
            description TEXT NOT NULL DEFAULT '', position INTEGER, PRIMARY KEY (kind, name));
        INSERT INTO group_workspace VALUES ('Dept', 'Workspace');
        INSERT INTO group_parent VALUES ('Team', 'Dept');
        INSERT INTO project_meta (kind, name, description, position) VALUES ('group', 'Team', 'Team notes', 4);").unwrap();
    db.execute(
        "INSERT INTO sessions VALUES ('existing', ?)",
        [source.to_str().unwrap()],
    )
    .unwrap();
    drop(db);
    let groups = GroupFolders {
        workspace: "Workspace".into(),
        groups: vec!["Team".into()],
        move_files,
    };
    let request = || MoveRequest {
        group_folders: Some(&groups),
        ..planned_move(&f, &source, &target)
    };
    let dry = run(request(), true, |_| {}).unwrap();
    assert_eq!(dry["group_folders"]["Team"], json!(target.join("Team")));
    assert!(!target.exists());
    let moved = run(request(), false, |_| {}).unwrap();
    assert_eq!(moved["ok"], true, "{moved:#}");
    assert!(target.join("Team").is_dir());
    assert_eq!(target.join("Team/report.txt").exists(), move_files);
    assert_eq!(target.join("Dept/Team/report.txt").exists(), !move_files);
    assert_eq!(
        fs::read(target.join("Dept/shared.txt")).unwrap(),
        b"workspace files"
    );
    let db = rusqlite::Connection::open(&database).unwrap();
    let meta = |db: &rusqlite::Connection| {
        db.query_row(
            "SELECT folder, description, position FROM project_meta WHERE name = 'Team'",
            [],
            |row| {
                Ok((
                    row.get::<_, Option<String>>(0)?,
                    row.get::<_, String>(1)?,
                    row.get::<_, i64>(2)?,
                ))
            },
        )
        .unwrap()
    };
    assert_eq!(
        meta(&db),
        (
            Some(target.join("Team").to_str().unwrap().into()),
            "Team notes".into(),
            4
        )
    );
    assert_eq!(
        db.query_row("SELECT cwd FROM sessions", [], |row| row
            .get::<_, String>(0))
            .unwrap(),
        target.to_str().unwrap()
    );
    db.execute(
        "UPDATE project_meta SET description = 'Updated notes' WHERE name = 'Team'",
        [],
    )
    .unwrap();
    drop(db);
    let undone = run(planned_move(&f, &target, &source), false, |_| {}).unwrap();
    assert_eq!(undone["ok"], true, "{undone:#}");
    assert!(source.join("Dept/Team/report.txt").exists());
    assert!(!target.exists());
    let db = rusqlite::Connection::open(&database).unwrap();
    assert_eq!(meta(&db), (None, "Updated notes".into(), 4));
}

#[test]
fn group_folder_starts_empty() {
    group_folder_fixture(false);
}

#[test]
fn group_folder_can_receive_its_files() {
    group_folder_fixture(true);
}

#[test]
fn merge_rollback_restores_both_folders_after_late_failure() {
    let f = Fixture::new();
    let source = f.locations.home.join("Project");
    let target = f.locations.home.join("Moved");
    let (transcript, _, _, transcript_before) = coordinated_fixture(&f, &source);
    f.create(&target.join("file.txt"), "destination");
    let occupied = transcript
        .parent()
        .unwrap()
        .with_file_name(encode_claude(&target));
    let moved = run(
        MoveRequest {
            conflict: ConflictMode::Merge,
            ..planned_move(&f, &source, &target)
        },
        false,
        |step| {
            if step.done == 5 {
                f.create(&occupied.join("keep.txt"), "concurrent edit");
            }
        },
    )
    .unwrap();
    assert_eq!(moved["ok"], false, "{moved:#}");
    assert_eq!(moved["rolled_back"], true, "{moved:#}");
    assert_eq!(
        fs::read(source.join("file.txt")).unwrap(),
        b"project contents"
    );
    assert_eq!(fs::read(target.join("file.txt")).unwrap(), b"destination");
    assert!(!target.join("file (2).txt").exists());
    assert_eq!(fs::read(transcript).unwrap(), transcript_before);
    assert_eq!(
        fs::read(occupied.join("keep.txt")).unwrap(),
        b"concurrent edit"
    );
}

fn claude_project(f: &Fixture, path: &Path) -> PathBuf {
    f.locations
        .home
        .join(".claude")
        .join("projects")
        .join(encode_claude(path))
}

fn cwd_line(path: &Path) -> String {
    format!("{}\n", json!({"cwd": path}))
}

#[test]
fn parallel_scan_plans_every_project_folder_in_order() {
    let f = Fixture::new();
    let home = &f.locations.home;
    let source = home.join("work").join("app");
    let target = home.join("moved").join("tool");
    fs::create_dir_all(&source).unwrap();
    let own = claude_project(&f, &source);
    let sub = claude_project(&f, &source.join("sub"));
    let other = home.join("work").join("other");
    let mut expected = Vec::new();
    for number in 0..12 {
        let file = own.join(format!("{number:02}.jsonl"));
        f.create(&file, cwd_line(&source));
        expected.push(file);
    }
    // Never mentions the source, yet shares its project folder name: `work-app` against `work/app`.
    f.create(&own.join("twin.jsonl"), cwd_line(&home.join("work-app")));
    f.create(&sub.join("chat.jsonl"), cwd_line(&source.join("sub")));
    expected.push(sub.join("chat.jsonl"));
    f.create(
        &claude_project(&f, &other).join("chat.jsonl"),
        cwd_line(&other),
    );

    let plan = plan_sessions(&source, &target, &f.locations).unwrap();
    assert_eq!(plan.transcript_updates[..13], expected[..]);
    assert_eq!(
        plan.edits
            .iter()
            .map(|edit| &edit.path)
            .collect::<Vec<_>>(),
        expected.iter().collect::<Vec<_>>()
    );
    assert!(plan
        .edits
        .iter()
        .all(|edit| edit.count == 1 && !edit.content.is_empty()));
    assert_eq!(
        plan.skipped,
        [format!(
            "{}: ambiguous Claude project encoding; kept directory name",
            own.display()
        )]
    );
    let renamed = claude_project(&f, &target.join("sub"));
    assert_eq!(
        plan.renames,
        [vec![
            "rename".to_owned(),
            sub.display().to_string(),
            renamed.display().to_string()
        ]]
    );
    assert_eq!(plan.chats.len(), 13);
    assert!(!plan.snapshots.contains(&claude_project(&f, &other).join("chat.jsonl")));
}

#[test]
fn prefilter_accepts_every_spelling_of_the_source() {
    use super::logs::Mention;
    use super::sessions::{ascii_json, quote};

    let f = Fixture::new();
    let home = &f.locations.home;
    let source = home.join("work").join("My App");
    let target = home.join("moved");
    let mention = Mention::new(&source);
    let plain = source.to_string_lossy().into_owned();
    let slash = plain.replace('\\', "/");
    let escaped = |text: &str| -> String {
        text.encode_utf16()
            .map(|unit| format!("\\u{unit:04X}"))
            .collect()
    };
    let percent = |text: &str| -> String { text.bytes().map(|b| format!("%{b:02x}")).collect() };
    let url = if cfg!(windows) { "file:///" } else { "file://" };
    let mut values = vec![
        plain.clone(),
        slash.clone(),
        format!("{plain}{}src", std::path::MAIN_SEPARATOR),
        "~/work/My App".to_owned(),
        "$USER_HOME$/work/My App/src".to_owned(),
        format!("file://{slash}"),
        format!("{url}{}", quote(&slash, true)),
        format!("{url}{}?x=1", quote(&slash, false)),
        format!("{url}{}", percent(&slash)),
    ];
    if cfg!(windows) {
        values.extend([
            plain.to_uppercase(),
            format!("\\\\?\\{plain}"),
            format!("//?/{slash}"),
            "~\\work\\my app".to_owned(),
        ]);
    }
    let mut lines: Vec<String> = values
        .iter()
        .flat_map(|value| {
            [
                json!({ "cwd": value }).to_string(),
                format!("{{\"cwd\":{}}}", ascii_json(value)),
                format!("{{\"cwd\":\"{}\"}}", escaped(value)),
            ]
        })
        .collect();
    lines.push(json!({ "cwd": slash }).to_string().replace('/', "\\/"));
    lines.push(format!("{{\"c\\u0077d\":{}}}", ascii_json(&plain)));
    for line in &lines {
        assert_eq!(
            rewrite_cwds(line.as_bytes(), &source, &target, home).1,
            1,
            "{line}"
        );
        assert!(mention.hits(line.as_bytes()), "{line}");
    }
    for value in [
        home.join("work").join("other"),
        home.join("work").join("My Application"),
        home.join("work").join("My App-old"),
    ] {
        let line = json!({ "cwd": value }).to_string();
        assert!(!mention.hits(line.as_bytes()), "{line}");
    }
    assert!(!mention.hits(br#"{"text":"My App \u001b[0m 50%"}"#));

    // A name that straddles two of the pieces a file is read in, plain and compressed.
    let line = cwd_line(&source);
    let at = line.find("My App").unwrap();
    let padding = "x".repeat((1 << 20) - at - 3 - 1);
    let data = format!("{padding}\n{line}");
    let project = claude_project(&f, &source);
    f.create(&project.join("big.jsonl"), &data);
    let mut encoder = flate2::write::GzEncoder::new(Vec::new(), Default::default());
    std::io::Write::write_all(&mut encoder, data.as_bytes()).unwrap();
    f.create(&project.join("packed.jsonl.gz"), encoder.finish().unwrap());
    fs::create_dir_all(&source).unwrap();
    let plan = plan_sessions(&source, &target, &f.locations).unwrap();
    assert_eq!(plan.edits.len(), 2);
}

// Time stamps and the machine's processes differ between two plans of the same move.
fn comparable(mut report: Value) -> Value {
    for key in ["backup", "blockers", "open_chats", "busy_chats"] {
        report.as_object_mut().unwrap().remove(key);
    }
    report
}

fn scanned_fixture() -> (Fixture, PathBuf) {
    let f = Fixture::new();
    let home = f.locations.home.clone();
    let source = home.join("work").join("app");
    f.create(&source.join("real").join("file"), "inside");
    f.create(
        &claude_project(&f, &source).join("chat.jsonl"),
        cwd_line(&source),
    );
    f.create(&home.join(".codex/sessions/day.jsonl"), cwd_line(&source));
    f.create(
        &home.join("AppData/Roaming/Sample/settings.json"),
        json!({ "folder": source }).to_string(),
    );
    (f, source)
}

#[test]
fn a_check_reuses_its_scan_and_a_run_does_not() {
    let (f, source) = scanned_fixture();
    let first = f.locations.home.join("first");
    let second = f.locations.home.join("second");
    let job = Arc::new(Job::new());
    f.create(&source.join("notes"), "top level");
    check(planned_move(&f, &source, &first), &job).unwrap();
    let cached = check(planned_move(&f, &source, &second), &job).unwrap();
    let fresh = run(planned_move(&f, &source, &second), true, |_| {}).unwrap();
    assert_eq!(cached["summary"]["codex"], 1, "{cached:#}");
    assert_eq!(cached["summary"]["claude_transcripts"], 1, "{cached:#}");
    assert_eq!(cached["summary"]["other"], 2, "{cached:#}");
    // "notes" and "real/file": the folder itself is not a file.
    assert_eq!(cached["source_files"], 2, "{cached:#}");
    assert_eq!(super::view::review(&cached)["sourceFiles"], 2);
    assert_eq!(comparable(cached), comparable(fresh));

    // The cached check keeps its tree; a run walks it again and sees the new link.
    create_link(
        &source.join("link"),
        &source.join("real"),
        cfg!(windows),
        true,
        &source.join("link"),
    )
    .unwrap();
    let cached = check(planned_move(&f, &source, &second), &job).unwrap();
    assert_eq!(cached["recreated_links"], json!([]));
    let fresh = run(planned_move(&f, &source, &second), true, |_| {}).unwrap();
    assert_eq!(fresh["recreated_links"].as_array().unwrap().len(), 1);
}

#[test]
fn a_cancelled_check_stops() {
    let (f, source) = scanned_fixture();
    let target = f.locations.home.join("new");
    let job = Arc::new(Job::new());
    job.cancel();
    let error = check(planned_move(&f, &source, &target), &job).unwrap_err();
    assert_eq!(error.to_string(), "the check was cancelled");
    assert!(job.cancelled());
}

#[test]
fn check_progress_never_goes_back() {
    let (f, source) = scanned_fixture();
    let target = f.locations.home.join("new");
    let job = Arc::new(Job::new());
    let seen = Arc::new(Mutex::new(Vec::new()));
    let events = seen.clone();
    job.on_progress(move |progress| {
        events
            .lock()
            .unwrap()
            .push((progress.check, progress.stage, progress.percent));
    });
    job.set_check(7);
    check(planned_move(&f, &source, &target), &job).unwrap();
    // A second pass of the same check reports its early stages again.
    job.set_check(8);
    check(planned_move(&f, &source, &target), &job).unwrap();
    job.finish();
    let seen = seen.lock().unwrap();
    assert!(seen.windows(2).all(|pair| pair[0].2 <= pair[1].2), "{seen:?}");
    assert_eq!(seen.first().unwrap().0, 7);
    assert_eq!(seen.last().unwrap().0, 8);
    assert_eq!(seen.last().unwrap().2, 100);
}

#[test]
fn destination_clashes_without_walking_the_source() {
    let f = Fixture::new();
    let source = f.locations.home.join("old");
    let target = f.locations.home.join("new");
    for file in ["same", "dir/same", "dir/only", "tree/one", "tree/two", "file"] {
        f.create(&source.join(file), "source");
    }
    for file in ["same", "dir/same", "tree", "file/inside", "extra"] {
        f.create(&target.join(file), "destination");
    }
    let found = destination(planned_move(&f, &source, &target))
        .unwrap()
        .unwrap();
    assert_eq!(found["merge"]["files_clashing"], 5, "{found:#}");
    assert_eq!(found["files"], 5);
    let dry = run(planned_move(&f, &source, &target), true, |_| {}).unwrap();
    assert_eq!(dry["destination"], found);
    let free = f.locations.home.join("free");
    assert!(destination(planned_move(&f, &source, &free))
        .unwrap()
        .is_none());
}

#[cfg(windows)]
#[test]
fn the_lock_probe_marks_its_blocker() {
    use std::os::windows::fs::OpenOptionsExt;

    let (f, source) = scanned_fixture();
    let target = f.locations.home.join("new");
    let _held = fs::OpenOptions::new()
        .read(true)
        .share_mode(0)
        .open(source.join("real").join("file"))
        .unwrap();
    let dry = run(planned_move(&f, &source, &target), true, |_| {}).unwrap();
    let locks: Vec<_> = view::review(&dry)["blockers"]
        .as_array()
        .unwrap()
        .iter()
        .filter(|blocker| blocker["lock"] == true)
        .cloned()
        .collect();
    assert_eq!(locks.len(), 1, "{dry:#}");
}

#[cfg(windows)]
#[test]
fn rename_waits_for_a_brief_refusal() {
    use std::os::windows::fs::OpenOptionsExt;

    let f = Fixture::new();
    let source = f.root.join("old");
    let target = f.root.join("new");
    f.create(&source.join("file"), "data");
    let held = fs::OpenOptions::new()
        .read(true)
        .share_mode(0)
        .open(source.join("file"))
        .unwrap();
    let release = std::thread::spawn(move || {
        std::thread::sleep(Duration::from_millis(200));
        drop(held);
    });
    filesystem::rename(&source, &target).unwrap();
    release.join().unwrap();
    assert_eq!(fs::read_to_string(target.join("file")).unwrap(), "data");
    assert!(!source.exists());
}

#[test]
fn undo_preserves_edits_made_after_a_conflict_move() {
    let f = Fixture::new();
    let source = f.locations.home.join("Project");
    let target = f.locations.home.join("Moved");
    f.create(&source.join("source.txt"), "source");
    f.create(&target.join("destination.txt"), "destination");
    let moved = run(
        MoveRequest {
            conflict: ConflictMode::Merge,
            ..planned_move(&f, &source, &target)
        },
        false,
        |_| {},
    )
    .unwrap();
    assert_eq!(moved["ok"], true, "{moved:#}");
    f.create(&target.join("source.txt"), "new edit");
    let undone = run(planned_move(&f, &target, &source), false, |_| {}).unwrap();
    assert_eq!(undone["ok"], false, "{undone:#}");
    assert!(undone["items"][0]["error"]
        .as_str()
        .unwrap()
        .contains("destination changed after the move"));
    assert_eq!(fs::read(target.join("source.txt")).unwrap(), b"new edit");
    assert!(!source.exists());
}

#[test]
fn only_the_user_folders_inside_the_deck_data_can_move() {
    let f = Fixture::new();
    let home = &f.locations.home;
    let check = |path: &str| excluded(&crate::compat::under(home, path), home, true);
    for path in [
        ".frugale/deck/Projects",
        ".frugale/deck/Projects/x",
        ".frugale/deck/Sessions",
        ".Frugale/Deck/PROJECTS/x",
        ".frugale/plugin/sessions",
        ".Frugale/Plugin/Sessions/x",
    ] {
        assert!(!check(path), "{path}");
    }
    for path in [
        ".frugale",
        ".frugale/deck",
        ".frugale/deck/store",
        ".frugale/deck/archive",
        ".frugale/deck/Projects-old",
        ".frugale/plugin",
        ".frugale/plugin/Projects",
        ".frugale/deck/Projects/x/node_modules",
    ] {
        assert!(check(path), "{path}");
    }
}

#[test]
fn a_protected_folder_says_why_and_checks_its_replacement() {
    let f = Fixture::new();
    let home = &f.locations.home;
    let file = home.join("file.txt");
    f.create(&file, "x");
    let refusal = |source: &Path| {
        let target = home.join("elsewhere");
        validate_paths(source, Some(&target), &f.root, &f.locations, true, true).unwrap_err()
    };
    let data = home.join(".frugale");
    for (source, kind) in [
        (data.clone(), Protection::Data),
        (home.clone(), Protection::Home),
        (home.join("code/.git"), Protection::System),
    ] {
        fs::create_dir_all(&source).unwrap();
        let error = refusal(&source);
        assert_eq!(error.downcast_ref::<Protected>().map(|p| p.0), Some(kind), "{error}");
    }
    assert!(refusal(&data).to_string().contains("own data"));
    let error = refusal(&file);
    assert!(error.downcast_ref::<Protected>().is_none());
    assert!(error.to_string().contains("not a folder"), "{error}");

    assert_eq!(unusable(&home.join("new/folder"), home), None);
    assert!(unusable(&data, home).unwrap().contains("own data"));
    assert!(unusable(&file.join("x"), home).unwrap().contains("not a folder"));
}

#[test]
fn default_root_keeps_an_existing_old_projects_folder() {
    let f = Fixture::new();
    let home = &f.locations.home;
    let at = |path: &str| crate::compat::under(home, path);
    assert_eq!(f.locations.default_root(), at("Frugale/Projects"));
    fs::create_dir_all(at("Frugale Deck/Sessions")).unwrap();
    fs::create_dir_all(at(".frugale/deck")).unwrap();
    assert_eq!(f.locations.default_root(), at(".frugale/deck/Projects"));
    fs::create_dir_all(at("Frugal Deck/Projects")).unwrap();
    assert_eq!(f.locations.default_root(), at("Frugal Deck/Projects"));
    fs::create_dir_all(at("Frugale Deck/Projects")).unwrap();
    assert_eq!(f.locations.default_root(), at("Frugale Deck/Projects"));
}

#[test]
fn several_copies_share_the_bar() {
    let mut sent = Vec::new();
    let mut emit = |progress: MoveProgress| sent.push(progress.percent);
    let mut progress = Progress::new(8, &mut emit);
    for index in 0..3 {
        progress.copy_band(index, 3);
        for stage in [FileStage::Copy, FileStage::Check] {
            progress.files(stage, 4, 4);
        }
    }
    progress.copy_percent = [90; 3];
    progress.copy_band(0, 1);
    assert_eq!(progress.copy_percent, [90; 3]);
    assert_eq!(sent, [0, 19, 33, 47, 61, 75, 90]);
}

// The default main folder, ~/.frugale/deck/Projects, with one project in it and its index.
fn main_folder(f: &Fixture) -> PathBuf {
    fs::create_dir_all(f.locations.home.join(".frugale").join("deck")).unwrap();
    let root = f.locations.default_root();
    f.create(&root.join("a").join("file"), "keep");
    write_index(f, &root, &[root.join("a")]);
    root
}

fn write_index(f: &Fixture, root: &Path, projects: &[PathBuf]) {
    let rows: Vec<_> = projects
        .iter()
        .map(|path| json!({"name":"a", "path":path, "last_used":1, "source":"hook"}))
        .collect();
    f.create(
        &f.locations.index(),
        json!({"root":root, "projects":rows}).to_string(),
    );
}

fn indexed(f: &Fixture) -> (PathBuf, Vec<PathBuf>) {
    let state = read_state(&f.locations).unwrap();
    let rows = state.projects.iter();
    let paths = rows.map(|row| PathBuf::from(row["path"].as_str().unwrap()));
    (state.root, paths.collect())
}

// Moves and returns the backup's timestamp.
fn moved(f: &Fixture, source: &Path, target: &Path) -> String {
    let result = run(planned_move(f, source, target), false, |_| {}).unwrap();
    assert_eq!(result["ok"], true, "{result:#}");
    let backup = Path::new(result["backup"].as_str().unwrap());
    backup.file_name().unwrap().to_str().unwrap().to_owned()
}

#[test]
fn moving_the_main_folder_carries_root_and_rows() {
    let f = Fixture::new();
    let root = main_folder(&f);
    let target = f.locations.home.join("Work");
    moved(&f, &root, &target);
    assert_eq!(fs::read(target.join("a").join("file")).unwrap(), b"keep");
    assert_eq!(indexed(&f), (target.clone(), vec![target.join("a")]));
}

#[test]
fn moving_a_parent_of_the_main_folder_carries_root() {
    let f = Fixture::new();
    let parent = f.locations.home.join("work");
    let root = parent.join("Projects");
    f.create(&root.join("a").join("file"), "keep");
    write_index(&f, &root, &[root.join("a")]);
    let target = f.locations.home.join("moved");
    moved(&f, &parent, &target);
    let new = target.join("Projects");
    assert_eq!(indexed(&f), (new.clone(), vec![new.join("a"), target]));
}

#[test]
fn moving_a_project_inside_the_main_folder_leaves_root() {
    let f = Fixture::new();
    let root = main_folder(&f);
    let target = f.locations.home.join("a");
    moved(&f, &root.join("a"), &target);
    assert_eq!(indexed(&f), (root, vec![target]));
}

#[test]
fn undo_restores_the_main_folder() {
    let f = Fixture::new();
    let root = main_folder(&f);
    let target = f.locations.home.join("Work");
    let time = moved(&f, &root, &target);
    undo(&f.locations, &time, &f.root, &mut ConfigUndo).unwrap();
    assert_eq!(indexed(&f), (root.clone(), vec![root.join("a")]));

    // The dialog's undo of a plain move is the reverse move.
    moved(&f, &root, &target);
    moved(&f, &target, &root);
    assert_eq!(indexed(&f), (root.clone(), vec![root.join("a")]));
}

#[test]
fn undo_keeps_a_main_folder_changed_after_the_move() {
    let f = Fixture::new();
    let root = main_folder(&f);
    let time = moved(&f, &root, &f.locations.home.join("Work"));
    let other = f.locations.home.join("other");
    write_index(&f, &other, &[]);
    undo(&f.locations, &time, &f.root, &mut ConfigUndo).unwrap();
    assert_eq!(indexed(&f), (other, vec![root.join("a")]));
}

#[test]
fn rolled_back_move_leaves_the_main_folder() {
    let f = Fixture::new();
    let root = main_folder(&f);
    let target = f.locations.home.join("Work");
    let claude = f.locations.home.join(".claude").join("projects");
    f.create(
        &claude.join(encode_claude(&root)).join("session.jsonl"),
        json!({"cwd":root}).to_string(),
    );
    let index = fs::read(f.locations.index()).unwrap();
    let occupied = claude.join(encode_claude(&target));
    let result = run(planned_move(&f, &root, &target), false, |step| {
        // After the index was written.
        if step.done == 5 {
            f.create(&occupied.join("keep.txt"), "created concurrently");
        }
    })
    .unwrap();
    assert_eq!(result["ok"], false, "{result:#}");
    assert_eq!(result["rolled_back"], true, "{result:#}");
    assert_eq!(fs::read(f.locations.index()).unwrap(), index);
    assert!(root.join("a").join("file").is_file());
}

#[test]
fn manifest_without_a_root_still_undoes() {
    let f = Fixture::new();
    let root = main_folder(&f);
    let target = f.locations.home.join("Work");
    let time = moved(&f, &root, &target);
    let file = f
        .locations
        .plugin()
        .join("move-backups")
        .join(&time)
        .join("manifest.json");
    let mut manifest: Value = serde_json::from_slice(&fs::read(&file).unwrap()).unwrap();
    assert!(manifest.as_object_mut().unwrap().remove("root").is_some());
    fs::write(&file, manifest.to_string()).unwrap();
    // An older move left the root where it was.
    write_index(&f, &root, &[target.join("a")]);
    undo(&f.locations, &time, &f.root, &mut ConfigUndo).unwrap();
    assert_eq!(fs::read(root.join("a").join("file")).unwrap(), b"keep");
    assert_eq!(indexed(&f), (root.clone(), vec![root.join("a")]));
}
