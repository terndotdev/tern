//! The server's database on its way between computers: a snapshot without what lets anyone in,
//! and one from elsewhere made ready for this computer. Nothing in an imported database starts
//! by itself: schedules arrive off, workflows paused, and work that was queued is dropped.

use std::collections::BTreeMap;
use std::path::Path;
use std::time::{Duration, Instant};

use rusqlite::backup::Backup;
use rusqlite::config::DbConfig;
use rusqlite::{Connection, OpenFlags, types::ValueRef};
use serde_json::Value;
use tern_protocol::backup::{BackupContents, BackupErrorReason as Reason};
use tern_server_store::{baseline, db::Database};

use crate::places::is_portable;
use crate::remap::{Remap, Style};
use crate::{Failure, secrets};

/// Who may connect and what may run without asking. They name this computer's clients, so they
/// never leave it, and an import keeps the ones here.
const ACCESS: [&str; 4] = [
    "auth_pairing_links",
    "auth_sessions",
    "auth_connect_devices",
    "peer_environment_links",
];
/// Also left behind: webhook deliveries, whose headers carry signatures, hook tokens, and
/// commands a person let run on the other computer.
const DROPPED: [&str; 6] = [
    "scheduled_task_webhook_deliveries",
    "scheduled_task_webhook_relay_deliveries",
    "scheduled_task_webhook_replay_keys",
    "scheduled_task_webhook_pending",
    "workflow_hooks",
    "layout_command_approvals",
];
/// Where a changed path would break what the text is checked by: the ledger, and approved
/// workflow definitions, which have to keep their hash.
const AS_THEY_ARE: [&str; 2] = ["effect_sql_migrations", APPROVED];
const DEFINITION: &str = "tern_definition_json";

/// What the engine says of a run a person paused.
const PAUSED: &str = "Paused by you. Resume the run to go on.";

/// What the user set up in tern rather than said in a thread: the table, what tells the user
/// which row it is, and the column. It loses its credentials as the settings do.
const SET_UP: [(&str, &str, &str); 9] = [
    ("projection_projects", "title", "scripts_json"),
    // What `projection_projects` was made from. The project above says what was left out.
    ("orchestration_events", "NULL", PROJECT_EVENT),
    ("scheduled_tasks", "title", "prompt"),
    ("workflow_triggers", "trigger_id", "tern_trigger_json"),
    ("workflow_runs", "title", "input_json"),
    ("workflow_runs", "title", DEFINITION),
    ("workflow_runs", "title", "tern_title"),
    ("workflow_waits", "workflow", "request_json"),
    (
        APPROVED,
        "replace(key, 'tern/definitions/', '')",
        "value_json",
    ),
];
const PROJECT_EVENT: &str = "payload_json";
/// The workflow definitions a person approved. One that changed is none, so it goes as a whole.
const APPROVED: &str = "workflow_store";

fn unreadable(error: rusqlite::Error) -> Failure {
    let full = error.sqlite_error_code() == Some(rusqlite::ErrorCode::DiskFull);
    let reason = if full { Reason::Disk } else { Reason::Damaged };
    Failure::new(reason, format!("The database: {error}"))
}

/// Opens the live database only to read it.
pub fn live(path: &Path) -> Result<Connection, Failure> {
    let flags = OpenFlags::SQLITE_OPEN_READ_ONLY | OpenFlags::SQLITE_OPEN_NO_MUTEX;
    let connection = Connection::open_with_flags(path, flags).map_err(unreadable)?;
    connection
        .busy_timeout(Duration::from_secs(5))
        .map_err(unreadable)?;
    Ok(connection)
}

/// The threads an agent works in right now.
pub fn running(connection: &Connection) -> Result<u32, Failure> {
    let sql = "SELECT COUNT(DISTINCT thread_id) FROM orchestration_v2_projection_runs \
               WHERE status IN ('preparing', 'starting', 'running', 'waiting')";
    connection
        .query_row(sql, [], |row| row.get(0))
        .map_err(unreadable)
}

pub fn refuse_running(connection: &Connection) -> Result<(), Failure> {
    match running(connection)? {
        0 => Ok(()),
        count => Err(Failure::new(
            Reason::Running,
            format!("{count} threads are still working. Wait for them or stop them first."),
        )),
    }
}

pub fn contents(connection: &Connection) -> Result<BackupContents, Failure> {
    let count = |table: &str| {
        let sql = format!("SELECT COUNT(*) FROM {table} WHERE deleted_at IS NULL");
        connection.query_row(&sql, [], |row| row.get(0))
    };
    let read = || {
        Ok(BackupContents {
            projects: count("projection_projects")?,
            threads: count("orchestration_v2_projection_threads")?,
        })
    };
    read().map_err(unreadable)
}

/// The projects and their folders.
pub fn projects(connection: &Connection) -> Result<Vec<(String, String)>, Failure> {
    let read = || {
        connection
            .prepare(
                "SELECT title, workspace_root FROM projection_projects \
                 WHERE deleted_at IS NULL ORDER BY title, project_id",
            )?
            .query_map([], |row| Ok((row.get(0)?, row.get(1)?)))?
            .collect::<rusqlite::Result<_>>()
    };
    read().map_err(unreadable)
}

/// The names of the folders directly in `folder` that threads without a project work in, both
/// written in `style`. A folder owned by a live project (such as a thread promoted to a project)
/// is left out so restore treats it as a project's folder, not an empty scratch thread folder.
/// Each is there once, also when Windows knows one by names in other cases.
pub fn folders_in(
    connection: &Connection,
    folder: &str,
    style: Style,
) -> Result<Vec<String>, Failure> {
    let read = || {
        connection
            .prepare(
                "SELECT DISTINCT json_extract(payload_json, '$.worktreePath') \
                 FROM orchestration_v2_projection_threads WHERE deleted_at IS NULL \
                 AND json_type(payload_json, '$.worktreePath') = 'text'",
            )?
            .query_map([], |row| row.get(0))?
            .collect::<rusqlite::Result<Vec<String>>>()
    };
    let normalize = |name: &str| match style {
        Style::Windows => name.to_lowercase(),
        Style::Posix => name.to_owned(),
    };
    let project_names: std::collections::HashSet<String> = projects(connection)?
        .into_iter()
        .filter_map(|(_, root)| {
            style
                .rest(&root, folder)
                .filter(|name| is_portable(name))
                .map(normalize)
        })
        .collect();
    let mut names = BTreeMap::new();
    for path in read().map_err(unreadable)? {
        // More than one name, `..` or a drive's would lead elsewhere.
        let name = style.rest(&path, folder).filter(|name| is_portable(name));
        if let Some(name) = name {
            let known = normalize(name);
            if !project_names.contains(&known) {
                names.entry(known).or_insert_with(|| name.to_owned());
            }
        }
    }
    Ok(names.into_values().collect())
}

/// The projects' own scripts, some of which run at once in a new worktree.
pub fn scripts(connection: &Connection) -> Result<Vec<Value>, Failure> {
    let read = || {
        connection
            .prepare("SELECT scripts_json FROM projection_projects WHERE deleted_at IS NULL")?
            .query_map([], |row| row.get(0))?
            .collect::<rusqlite::Result<Vec<String>>>()
    };
    let scripts = read().map_err(unreadable)?.into_iter();
    Ok(scripts
        .filter_map(|text| serde_json::from_str(&text).ok())
        .collect())
}

/// The schedules that are on and the workflow runs that have not ended.
pub fn automatic(connection: &Connection) -> Result<u32, Failure> {
    let sql = "SELECT (SELECT COUNT(*) FROM scheduled_tasks WHERE enabled = 1) \
               + (SELECT COUNT(*) FROM workflow_triggers WHERE next_at != '' \
                    AND tern_trigger_json IS NOT NULL) \
               + (SELECT COUNT(*) FROM workflow_runs WHERE ended_at IS NULL \
                    AND status != 'paused')";
    connection
        .query_row(sql, [], |row| row.get(0))
        .map_err(unreadable)
}

/// Copies the live database to `to` while the server goes on, takes out what lets anyone in and
/// gives where that was in what the user set up. The copy is written anew, so nothing that was
/// deleted, now or before, is left in its pages.
pub fn snapshot(live: &Connection, to: &Path) -> Result<Vec<String>, Failure> {
    let mut copy = Connection::open(to).map_err(unreadable)?;
    let pause = Duration::from_millis(50);
    Backup::new(live, &mut copy)
        .and_then(|backup| backup.run_to_completion(i32::MAX, pause, None))
        .map_err(unreadable)?;
    refuse_running(&copy)?;
    let clean = || {
        copy.pragma_update(None, "journal_mode", "DELETE")?;
        without_access(&copy)?;
        let removed = without_credentials(&copy)?;
        copy.execute_batch("VACUUM")?;
        Ok(removed)
    };
    clean().map_err(unreadable)
}

fn without_access(connection: &Connection) -> rusqlite::Result<()> {
    for table in ACCESS.iter().chain(&DROPPED) {
        connection.execute(&format!("DELETE FROM {table}"), [])?;
    }
    connection.execute(
        "UPDATE scheduled_tasks SET webhook_token = NULL, webhook_secret = NULL",
        [],
    )?;
    Ok(())
}

fn without_credentials(connection: &Connection) -> rusqlite::Result<Vec<String>> {
    let mut removed = Vec::new();
    for (table, name, column) in SET_UP {
        let rows: Vec<(i64, Option<String>, String)> = connection
            .prepare(&format!(
                "SELECT rowid, {name}, {column} FROM {table} WHERE {column} IS NOT NULL{}",
                if column == PROJECT_EVENT {
                    " AND aggregate_kind = 'project'"
                } else {
                    ""
                }
            ))?
            .query_map([], |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?)))?
            .collect::<rusqlite::Result<_>>()?;
        for (row, name, text) in rows {
            let named = column.strip_prefix("tern_").unwrap_or(column);
            let (mut at, mut value) = (named, Value::String(text));
            if column.ends_with("_json")
                && let Some(fields) = value
                    .as_str()
                    .and_then(|text| serde_json::from_str(text).ok())
            {
                (at, value) = ("", fields);
            }
            let mut found = Vec::new();
            secrets::json(&mut value, at, &mut found);
            if found.is_empty() {
                continue;
            }
            if table == APPROVED {
                connection.execute(&format!("DELETE FROM {table} WHERE rowid = ?1"), [row])?;
            } else {
                let text = value
                    .as_str()
                    .map_or_else(|| value.to_string(), str::to_owned);
                let update = format!("UPDATE {table} SET {column} = ?1 WHERE rowid = ?2");
                connection.execute(&update, (text, row))?;
            }
            let name = name.iter();
            removed
                .extend(name.flat_map(|name| found.iter().map(move |at| format!("{name}: {at}"))));
        }
    }
    removed.sort();
    removed.dedup();
    Ok(removed)
}

type Objects = BTreeMap<(String, String), String>;

/// The database's tables, views and triggers, by kind and name, as they were written.
fn objects(connection: &Connection) -> rusqlite::Result<Objects> {
    connection
        .prepare(
            "SELECT type, name, COALESCE(sql, '') FROM sqlite_schema \
             WHERE type != 'index' AND name NOT LIKE 'sqlite\\_%' ESCAPE '\\'",
        )?
        .query_map([], |row| Ok(((row.get(0)?, row.get(1)?), row.get(2)?)))?
        .collect()
}

fn columns(connection: &Connection, table: &str) -> rusqlite::Result<Vec<(String, String)>> {
    connection
        .prepare("SELECT name, type FROM pragma_table_info(?1)")?
        .query_map([table], |row| Ok((row.get(0)?, row.get(1)?)))?
        .collect()
}

/// Checks that the database in `folder` is whole and is one this tern reads, and leaves it with
/// tern's own triggers, whatever it came with. `scratch` is an empty folder.
pub fn adopt(folder: &Path, scratch: &Path) -> Result<(), Failure> {
    let path = folder.join(tern_server_store::db::FILE_NAME);
    let failed =
        |error: tern_server_store::db::OpenError| Failure::new(Reason::Damaged, error.to_string());
    drop(Database::open(scratch).map_err(failed)?);
    let ours = live(&scratch.join(tern_server_store::db::FILE_NAME))?;
    let ours = (objects(&ours).map_err(unreadable)?, ours);

    let theirs = Connection::open(&path).map_err(unreadable)?;
    for (setting, on) in [
        (DbConfig::SQLITE_DBCONFIG_DEFENSIVE, true),
        (DbConfig::SQLITE_DBCONFIG_TRUSTED_SCHEMA, false),
        (DbConfig::SQLITE_DBCONFIG_ENABLE_TRIGGER, false),
        (DbConfig::SQLITE_DBCONFIG_ENABLE_VIEW, false),
    ] {
        theirs.set_db_config(setting, on).map_err(unreadable)?;
    }
    let health: String = theirs
        .query_row("PRAGMA quick_check(1)", [], |row| row.get(0))
        .map_err(unreadable)?;
    if health != "ok" {
        return Err(Failure::new(
            Reason::Damaged,
            format!("The database: {health}"),
        ));
    }
    if let Err(mismatch) = baseline::check(&theirs).map_err(unreadable)? {
        let message = format!("the database is from another version of tern: {mismatch}");
        return Err(Failure::new(Reason::OtherVersion, message));
    }
    same_schema(&theirs, &ours.1, &ours.0)?;
    drop(theirs);
    // Adds the columns tern itself has added since.
    drop(Database::open(folder).map_err(failed)?);
    Ok(())
}

fn same_schema(
    theirs: &Connection,
    ours: &Connection,
    objects_here: &Objects,
) -> Result<(), Failure> {
    let foreign = |name: &str| {
        Failure::new(
            Reason::Damaged,
            format!("tern has no {name} in its database"),
        )
    };
    let spelled = |sql: &str| {
        sql.replace(['"', '`'], "")
            .split_whitespace()
            .collect::<String>()
    };
    let found = objects(theirs).map_err(unreadable)?;
    for ((kind, name), sql) in &found {
        if kind != "table" {
            theirs
                .execute_batch(&format!("DROP {kind} \"{}\"", name.replace('"', "\"\"")))
                .map_err(unreadable)?;
            continue;
        }
        let here = objects_here
            .get(&(kind.clone(), name.clone()))
            .ok_or_else(|| foreign(name))?;
        let is_virtual = |sql: &str| sql.to_uppercase().starts_with("CREATE VIRTUAL");
        if (is_virtual(sql) || is_virtual(here)) && spelled(sql) != spelled(here) {
            return Err(foreign(name));
        }
        let known = columns(theirs, name).map_err(unreadable)?;
        for (column, _) in columns(ours, name).map_err(unreadable)? {
            if !column.starts_with("tern_") && !known.iter().any(|(known, _)| *known == column) {
                return Err(foreign(&format!("{name} without {column}")));
            }
        }
    }
    for ((kind, name), sql) in objects_here {
        if kind == "trigger" {
            theirs.execute_batch(sql).map_err(unreadable)?;
        } else if !found.contains_key(&(kind.clone(), name.clone())) {
            return Err(foreign(&format!("version without {name}")));
        }
    }
    Ok(())
}

/// Makes an adopted database this computer's: its paths lead here and nothing in it runs by
/// itself.
pub fn settle(path: &Path, remap: &Remap, now: &str) -> Result<(), Failure> {
    let run = || {
        let mut connection = Connection::open(path)?;
        connection.pragma_update(None, "journal_mode", "DELETE")?;
        let transaction = connection.transaction()?;
        without_access(&transaction)?;
        rewrite(&transaction, remap)?;
        quiet(&transaction, now)?;
        transaction.commit()
    };
    run().map_err(unreadable)
}

/// Waits until no one has the database at `path` open any more, and leaves all of it in its one
/// file.
pub fn close(path: &Path, wait: Duration) -> Result<(), Failure> {
    let connection = Connection::open(path).map_err(unreadable)?;
    let give_up = Instant::now() + wait;
    loop {
        // SQLite takes the write-ahead log away only for the last one that has it open.
        let mode = connection.pragma_update_and_check(None, "journal_mode", "DELETE", |row| {
            row.get::<_, String>(0)
        });
        match mode {
            Ok(mode) if mode == "delete" => return Ok(()),
            Err(error) if error.sqlite_error_code() != Some(rusqlite::ErrorCode::DatabaseBusy) => {
                return Err(unreadable(error));
            }
            _ if Instant::now() < give_up => {
                #[cfg(test)]
                testing::refused();
                std::thread::sleep(Duration::from_millis(50));
            }
            _ => {
                let message = "Another program has tern's database open. Close it and try again.";
                return Err(Failure::new(Reason::Disk, message));
            }
        }
    }
}

/// Has the clients that may connect to the database at `here` connect to the one at `path` too,
/// and no others.
pub fn keep_access(path: &Path, here: &Path) -> Result<(), Failure> {
    let run = || {
        let mut connection = Connection::open(path)?;
        connection.execute("ATTACH DATABASE ?1 AS here", [here.to_string_lossy()])?;
        let transaction = connection.transaction()?;
        for table in ACCESS {
            let columns: Vec<String> = columns(&transaction, table)?
                .into_iter()
                .map(|(name, _)| name)
                .collect();
            let columns = columns.join(", ");
            transaction.execute_batch(&format!(
                "DELETE FROM main.{table};
                 INSERT INTO main.{table} ({columns}) SELECT {columns} FROM here.{table};"
            ))?;
        }
        transaction.commit()
    };
    run().map_err(unreadable)
}

/// Rewrites the paths in every text of the database.
fn rewrite(connection: &Connection, remap: &Remap) -> rusqlite::Result<()> {
    let tables = objects(connection)?;
    let search = "orchestration_v2_message_search";
    for (kind, table) in tables.keys() {
        // The search index follows the messages through its triggers.
        if kind != "table" || table.starts_with(search) || AS_THEY_ARE.contains(&table.as_str()) {
            continue;
        }
        // The one table without row ids holds paths inside a repository.
        if connection
            .prepare(&format!("SELECT rowid FROM {table}"))
            .is_err()
        {
            continue;
        }
        let texts: Vec<String> = columns(connection, table)?
            .into_iter()
            .filter(|(name, kind)| kind == "TEXT" && name != DEFINITION)
            .map(|(name, _)| name)
            .collect();
        if !texts.is_empty() {
            rewrite_table(connection, remap, table, &texts)?;
        }
    }
    Ok(())
}

fn rewrite_table(
    connection: &Connection,
    remap: &Remap,
    table: &str,
    texts: &[String],
) -> rusqlite::Result<()> {
    let mut select = connection.prepare(&format!(
        "SELECT rowid, {} FROM {table} WHERE rowid > ?1 ORDER BY rowid LIMIT 100",
        texts.join(", ")
    ))?;
    let mut after = i64::MIN;
    loop {
        let mut changes: Vec<(i64, Vec<(&str, String)>)> = Vec::new();
        let mut rows = select.query([after])?;
        let mut read = 0;
        while let Some(row) = rows.next()? {
            after = row.get(0)?;
            read += 1;
            let mut changed = Vec::new();
            for (index, name) in texts.iter().enumerate() {
                if let ValueRef::Text(text) = row.get_ref(index + 1)?
                    && let Ok(text) = std::str::from_utf8(text)
                    && let Some(text) = remap.column(text, name.ends_with("_json"))
                {
                    changed.push((name.as_str(), text));
                }
            }
            if !changed.is_empty() {
                changes.push((after, changed));
            }
        }
        drop(rows);
        for (row, changed) in changes {
            let set: Vec<String> = changed
                .iter()
                .enumerate()
                .map(|(index, (name, _))| format!("{name} = ?{}", index + 1))
                .collect();
            let sql = format!(
                "UPDATE {table} SET {} WHERE rowid = ?{}",
                set.join(", "),
                changed.len() + 1
            );
            let mut update = connection.prepare_cached(&sql)?;
            for (index, (_, text)) in changed.iter().enumerate() {
                update.raw_bind_parameter(index + 1, text)?;
            }
            update.raw_bind_parameter(changed.len() + 1, row)?;
            update.raw_execute()?;
        }
        if read < 100 {
            return Ok(());
        }
    }
}

/// Turns off what would start by itself, and has each thread go on in a new session: the ones
/// its agent kept are on the other computer. The next message hands the conversation over, as
/// it does after a session is lost (`turns::handoff`).
fn quiet(connection: &Connection, now: &str) -> rusqlite::Result<()> {
    connection.execute_batch(
        "UPDATE scheduled_tasks SET enabled = 0, next_run_at = NULL;
         UPDATE workflow_triggers SET next_at = '', tern_trigger_json =
             json_set(tern_trigger_json, '$.trigger.configuration.enabled', json('false'))
           WHERE tern_trigger_json IS NOT NULL;
         UPDATE orchestration_v2_projection_threads SET payload_json =
             json_set(payload_json, '$.limitRecovery.autoResume', json('false'))
           WHERE json_extract(payload_json, '$.limitRecovery.autoResume') = 1;
         UPDATE orchestration_v2_projection_provider_threads SET status = 'error', payload_json =
             json_set(payload_json, '$.status', 'error')
           WHERE json_extract(payload_json, '$.nativeThreadRef.nativeId') IS NOT NULL;",
    )?;
    connection.execute(
        "UPDATE workflow_runs SET status = 'paused', detail = ?1, held = 1, updated_at = ?2 \
         WHERE ended_at IS NULL",
        [PAUSED, now],
    )?;
    connection.execute(
        "UPDATE orchestration_v2_effect_outbox SET status = 'cancelled', completed_at = ?1, \
         updated_at = ?1, lease_owner = NULL, lease_expires_at = NULL \
         WHERE status IN ('pending', 'running')",
        [now],
    )?;
    let watched: Vec<(String, String)> = connection
        .prepare(
            "SELECT thread_id, payload_json FROM orchestration_v2_projection_threads \
             WHERE json_extract(payload_json, '$.pullRequests') LIKE '%\"watch\"%'",
        )?
        .query_map([], |row| Ok((row.get(0)?, row.get(1)?)))?
        .collect::<rusqlite::Result<_>>()?;
    for (thread, payload) in watched {
        if let Some(payload) = without_watches(&payload) {
            connection.execute(
                "UPDATE orchestration_v2_projection_threads SET payload_json = ?1 \
                 WHERE thread_id = ?2",
                [payload, thread],
            )?;
        }
    }
    Ok(())
}

/// The thread with the watches on its pull requests ended, as archiving it ends them.
fn without_watches(payload: &str) -> Option<String> {
    let mut thread: Value = serde_json::from_str(payload).ok()?;
    for link in thread["pullRequests"].as_array_mut()? {
        let link = link.as_object_mut()?;
        if let Some(watch) = link.shift_remove("watch") {
            link.insert("endedWatch".into(), watch);
        }
    }
    Some(thread.to_string())
}

#[cfg(test)]
pub mod testing {
    use std::cell::RefCell;

    type Then = Box<dyn FnOnce()>;

    thread_local! {
        static REFUSED: RefCell<Option<Then>> = const { RefCell::new(None) };
    }

    /// Has `then` run once [`super::close`] found that someone else has the database open.
    pub fn when_refused(then: impl FnOnce() + 'static) {
        REFUSED.set(Some(Box::new(then)));
    }

    pub(super) fn refused() {
        if let Some(then) = REFUSED.take() {
            then();
        }
    }
}
