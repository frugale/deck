use super::backup::{db_signature, sidecar, with_database_snapshot};
use super::config::{translate_value, SavedPaths};
use super::filesystem::Signature;
use super::sessions::PathRewrite;
use anyhow::{ensure, Result};
use rusqlite::hooks::{AuthAction, AuthContext, Authorization};
use rusqlite::types::Value;
use rusqlite::{params, Connection, ErrorCode, OpenFlags, OptionalExtension, TransactionBehavior};
use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) enum Kind {
    Deck,
    Vscode,
    Codex,
    Modrinth,
    Generic,
}

#[derive(Clone)]
pub(super) struct SqlEdit {
    pub expected: [Option<Signature>; 2],
    updates: Vec<(String, Vec<Value>, usize)>,
    generic: bool,
}

fn name(text: &str) -> String {
    format!("\"{}\"", text.replace('"', "\"\""))
}

impl SqlEdit {
    pub(super) fn plan(
        path: &Path,
        kind: Kind,
        rewrite: &PathRewrite,
        saved: &SavedPaths,
        groups: &BTreeMap<String, PathBuf>,
        deadline: Option<Instant>,
        running: bool,
    ) -> Result<(Self, usize, Vec<String>)> {
        let expected = db_signature(path)?;
        let generic = kind == Kind::Generic;
        let (updates, count, manual) = with_database_snapshot(path, &expected, |mut db| {
            if let Some(deadline) = deadline {
                db.progress_handler(1000, Some(move || Instant::now() >= deadline))?;
            }
            let (mut updates, mut count, manual) = sql_updates(&db, kind, rewrite, saved)?;
            if kind == Kind::Deck {
                for (group, folder) in groups {
                    updates.push((
                        "INSERT INTO project_meta (kind, name, folder) VALUES ('group', ?, ?)
                         ON CONFLICT(kind, name) DO UPDATE SET folder = excluded.folder
                         WHERE project_meta.folder IS NULL OR project_meta.folder = ''"
                            .into(),
                        vec![
                            Value::Text(group.clone()),
                            Value::Text(
                                folder
                                    .to_str()
                                    .ok_or_else(|| anyhow::anyhow!("group folder is not Unicode"))?
                                    .into(),
                            ),
                        ],
                        1,
                    ));
                    count += 1;
                }
            }
            if count > 0 && !running {
                apply(&mut db, &updates, generic)?;
            }
            Ok((updates, count, manual))
        })?;
        Ok((
            Self {
                expected,
                updates,
                generic,
            },
            count,
            manual,
        ))
    }

    // False means SQLite could not obtain the exclusive lock. The callback
    // persists the undo entry before any row can change.
    pub(super) fn write(&self, path: &Path, before: impl FnOnce() -> Result<()>) -> Result<bool> {
        ensure!(
            db_signature(path)? == self.expected,
            "file changed before rewriting: {}",
            path.display()
        );
        let mut db = Connection::open_with_flags(path, OpenFlags::SQLITE_OPEN_READ_WRITE)?;
        db.busy_timeout(Duration::from_millis(200))?;
        set_authorizer(&mut db, self.generic)?;
        let tx = match db.transaction_with_behavior(TransactionBehavior::Exclusive) {
            Err(rusqlite::Error::SqliteFailure(error, _))
                if matches!(
                    error.code,
                    ErrorCode::DatabaseBusy | ErrorCode::DatabaseLocked
                ) =>
            {
                return Ok(false)
            }
            other => other?,
        };
        let current = db_signature(path)?;
        let wal_stable = current[1] == self.expected[1]
            || self.expected[1].is_none()
                && std::fs::metadata(sidecar(path, "-wal")).is_ok_and(|info| info.len() == 0);
        ensure!(
            current[0] == self.expected[0] && wal_stable,
            "file changed before rewriting: {}",
            path.display()
        );
        before()?;
        apply_updates(&tx, &self.updates)?;
        tx.commit()?;
        Ok(true)
    }
}

type Updates = Vec<(String, Vec<Value>, usize)>;

fn sql_updates(
    db: &Connection,
    kind: Kind,
    rewrite: &PathRewrite,
    saved: &SavedPaths,
) -> Result<(Updates, usize, Vec<String>)> {
    let mut ordinary = BTreeSet::new();
    if kind == Kind::Generic {
        let mut stmt = db.prepare("PRAGMA table_list")?;
        let rows = stmt.query_map([], |row| {
            Ok((
                row.get::<_, String>(0)?,
                row.get::<_, String>(1)?,
                row.get::<_, String>(2)?,
            ))
        })?;
        for row in rows {
            let (schema, table, kind) = row?;
            if schema == "main" && kind == "table" {
                ordinary.insert(table);
            }
        }
    }
    let mut updates = Vec::new();
    let mut count = 0;
    let mut manual = Vec::new();
    let mut stmt = db.prepare("SELECT name FROM sqlite_schema WHERE type='table'")?;
    for table in stmt.query_map([], |row| row.get::<_, String>(0))? {
        let table = table?;
        if kind == Kind::Generic && (table.starts_with("sqlite_") || !ordinary.contains(&table)) {
            continue;
        }
        let table_sql = name(&table);
        let mut info = db.prepare(&format!("PRAGMA table_info({table_sql})"))?;
        for col in info.query_map([], |row| {
            Ok((row.get::<_, String>(1)?, row.get::<_, String>(2)?))
        })? {
            let (col, declaration) = col?;
            let pair = (table.as_str(), col.as_str());
            let manual_column = kind == Kind::Modrinth && pair != ("instances", "path");
            let selected = match kind {
                Kind::Codex | Kind::Generic => declaration.eq_ignore_ascii_case("TEXT"),
                Kind::Modrinth if manual_column => declaration.eq_ignore_ascii_case("TEXT"),
                Kind::Modrinth => true,
                Kind::Deck => pair == ("sessions", "cwd"),
                Kind::Vscode => pair == ("ItemTable", "value"),
            };
            if !selected {
                continue;
            }
            let col_sql = name(&col);
            let condition = if kind == Kind::Vscode {
                format!("typeof({col_sql}) IN ('text', 'blob')")
            } else {
                format!("typeof({col_sql}) = 'text'")
            };
            let mut data = db.prepare(&format!(
                "SELECT {col_sql}, count(*) FROM {table_sql} WHERE {condition} GROUP BY {col_sql} COLLATE BINARY"
            ))?;
            for row in data.query_map([], |row| {
                Ok((row.get::<_, Value>(0)?, row.get::<_, i64>(1)?))
            })? {
                let (old, rows) = row?;
                let rows = usize::try_from(rows)?;
                let text = match &old {
                    Value::Text(text) => text,
                    Value::Blob(blob) => match std::str::from_utf8(blob) {
                        Ok(text) => text,
                        Err(_) => continue,
                    },
                    _ => continue,
                };
                let (changed, matches) = if kind == Kind::Generic {
                    saved.rewrite(text)
                } else {
                    translate_value(text, &|text| rewrite.rewrite(text))?
                };
                if matches == 0 {
                    continue;
                }
                if manual_column {
                    manual.push(format!("{table}.{col}"));
                    break;
                }
                let changed = if matches!(old, Value::Blob(_)) {
                    Value::Blob(changed.into_bytes())
                } else {
                    Value::Text(changed)
                };
                let predicate = format!("WHERE {condition} AND {col_sql} COLLATE BINARY = ?");
                let (set, args) = if kind == Kind::Generic {
                    (
                        format!("replace({col_sql}, ?, ?)"),
                        vec![old.clone(), changed, old],
                    )
                } else {
                    ("?".to_owned(), vec![changed, old])
                };
                updates.push((
                    format!("UPDATE {table_sql} SET {col_sql} = {set} {predicate}"),
                    args,
                    rows,
                ));
                count += matches * rows;
            }
        }
    }
    Ok((updates, count, manual))
}

fn set_authorizer(db: &mut Connection, generic: bool) -> Result<()> {
    if generic {
        db.authorizer(Some(|ctx: AuthContext<'_>| {
            if ctx.accessor.is_some()
                && matches!(
                    ctx.action,
                    AuthAction::Insert { .. }
                        | AuthAction::Delete { .. }
                        | AuthAction::Update { .. }
                )
            {
                Authorization::Deny
            } else {
                Authorization::Allow
            }
        }))?;
    }
    Ok(())
}

fn apply(db: &mut Connection, updates: &Updates, generic: bool) -> Result<()> {
    set_authorizer(db, generic)?;
    let tx = db.transaction()?;
    apply_updates(&tx, updates)?;
    tx.commit()?;
    Ok(())
}

fn orphans(db: &Connection) -> Result<BTreeSet<(String, Option<i64>, String, i64)>> {
    let mut stmt = db.prepare("PRAGMA foreign_key_check")?;
    let records = stmt.query_map(params![], |row| {
        Ok((row.get(0)?, row.get(1)?, row.get(2)?, row.get(3)?))
    })?;
    Ok(records.collect::<rusqlite::Result<_>>()?)
}

fn apply_updates(db: &Connection, updates: &Updates) -> Result<()> {
    let old = orphans(db)?;
    for (sql, args, rows) in updates {
        ensure!(
            db.execute(sql, rusqlite::params_from_iter(args))? == *rows,
            "database rows changed during migration"
        );
    }
    ensure!(
        orphans(db)?.is_subset(&old),
        "database references would be orphaned by the migration"
    );
    Ok(())
}

pub(super) fn undo_deck(
    database: &Path,
    snapshot: &Path,
    source: &Path,
    target: &Path,
    home: &Path,
    groups: &BTreeMap<String, PathBuf>,
) -> Result<()> {
    let old = Connection::open_with_flags(snapshot, OpenFlags::SQLITE_OPEN_READ_ONLY)?;
    let mut live = Connection::open_with_flags(database, OpenFlags::SQLITE_OPEN_READ_WRITE)?;
    live.busy_timeout(Duration::from_millis(200))?;
    let tx = live.transaction_with_behavior(TransactionBehavior::Immediate)?;
    let rewrite = PathRewrite::new(source, target, home);
    if old.table_exists(None, "sessions")? {
        let key = if old.column_exists(None, "sessions", "id")? {
            "id"
        } else {
            "rowid"
        };
        let mut past = old.prepare(&format!(
            "SELECT {key}, cwd FROM sessions WHERE typeof(cwd) = 'text'"
        ))?;
        let mut restore = tx.prepare(&format!(
            "UPDATE sessions SET cwd = ? WHERE {key} = ? AND cwd = ? COLLATE BINARY"
        ))?;
        for row in past.query_map([], |row| {
            Ok((row.get::<_, Value>(0)?, row.get::<_, String>(1)?))
        })? {
            let (id, cwd) = row?;
            let (moved, count) = translate_value(&cwd, &|text| rewrite.rewrite(text))?;
            if count > 0 {
                restore.execute(params![cwd, id, moved])?;
            }
        }
    }
    for (group, folder) in groups {
        let previous = old
            .query_row(
                "SELECT folder FROM project_meta WHERE kind = 'group' AND name = ?",
                [group],
                |row| row.get::<_, Option<String>>(0),
            )
            .optional()?;
        let folder = folder
            .to_str()
            .ok_or_else(|| anyhow::anyhow!("group folder is not Unicode"))?;
        if previous.is_none() {
            tx.execute("DELETE FROM project_meta WHERE kind = 'group' AND name = ? AND folder = ? AND description = '' AND position IS NULL",
                params![group, folder])?;
        }
        tx.execute(
            "UPDATE project_meta SET folder = ? WHERE kind = 'group' AND name = ? AND folder = ?",
            params![previous.flatten(), group, folder],
        )?;
    }
    tx.commit()?;
    Ok(())
}
