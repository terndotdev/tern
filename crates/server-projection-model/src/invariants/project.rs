//! A project's row becomes its shell with every field in the schema's order, or is refused for
//! a column that holds what upstream would not read.

use serde_json::{Value, json};

use super::{CASES, Draw};
use crate::shell::project::{ProjectRow, project};
use crate::shell::rows::Cell;
use crate::shell::thread::Unported;

fn text(text: impl Into<String>) -> Cell {
    Cell::Text(text.into())
}

fn nullable(draw: &mut Draw, value: &str) -> Cell {
    if draw.below(2) == 0 {
        Cell::Null
    } else {
        text(value)
    }
}

pub(super) fn row(draw: &mut Draw, id: usize) -> ProjectRow {
    let model = json!({ "instanceId": "codex", "model": "m" }).to_string();
    ProjectRow {
        project_id: text(format!("project-{id}")),
        title: text(*draw.pick(&["tern", " tern "])),
        has_custom_title: Cell::Integer(draw.below(2) as i64),
        workspace_root: text(format!("/w/{}", draw.below(4))),
        default_model_selection: nullable(draw, &model),
        default_thread_env_mode: nullable(draw, "worktree"),
        auto_pull: Cell::Integer(draw.below(2) as i64),
        favicon_path: nullable(draw, " icon.png "),
        project_icon: nullable(draw, r#"{"kind":"emoji","emoji":"a"}"#),
        scripts: text("[]"),
        tracked_folders: text(r#"[{"path":"p","name":"n"}]"#),
        pinned_at: nullable(draw, "2026-12-02T05:00:00.000Z"),
        archived_at: nullable(draw, "2026-12-03T05:00:00.000Z"),
        created_at: text("2026-12-01T05:00:00.000Z"),
        updated_at: text("2026-12-04T05:00:00.000Z"),
        fallback_model_selection: nullable(draw, &model),
        default_runtime_mode: nullable(draw, "full-access"),
    }
}

/// A column's text as the shell sends it, `null` for SQL `NULL`.
fn sent(cell: &Cell) -> Value {
    match cell {
        Cell::Text(text) => json!(text.trim()),
        _ => Value::Null,
    }
}

fn parsed(cell: &Cell) -> Value {
    match cell {
        Cell::Text(text) => serde_json::from_str(text).unwrap(),
        _ => Value::Null,
    }
}

#[test]
fn invariant_a_projects_shell_holds_its_row_in_the_schemas_order() {
    let mut draw = Draw::new(0x9201);
    for case in 0..CASES {
        let row = row(&mut draw, case);
        let project = project(&row).unwrap();
        let identity = draw
            .pick(&[Value::Null, json!({ "canonicalKey": "k" })])
            .clone();
        assert_eq!(Value::String(project.id.clone()), sent(&row.project_id));
        assert_eq!(
            Value::String(project.workspace_root.clone()),
            sent(&row.workspace_root)
        );
        let mut expected = vec![
            ("id", sent(&row.project_id)),
            ("title", json!("tern")),
            ("hasCustomTitle", json!(row.has_custom_title.is_one())),
            ("workspaceRoot", sent(&row.workspace_root)),
            ("repositoryIdentity", identity.clone()),
            (
                "defaultModelSelection",
                parsed(&row.default_model_selection),
            ),
            ("defaultThreadEnvMode", sent(&row.default_thread_env_mode)),
            ("autoPull", json!(row.auto_pull.is_one())),
            ("faviconPath", sent(&row.favicon_path)),
            ("projectIcon", parsed(&row.project_icon)),
            ("scripts", parsed(&row.scripts)),
            ("trackedFolders", parsed(&row.tracked_folders)),
            ("pinnedAt", sent(&row.pinned_at)),
            ("archivedAt", sent(&row.archived_at)),
            ("createdAt", sent(&row.created_at)),
            ("updatedAt", sent(&row.updated_at)),
        ];
        // The two fields newer than the table are left out rather than sent as `null`.
        if row.fallback_model_selection != Cell::Null {
            expected.push((
                "fallbackModelSelection",
                parsed(&row.fallback_model_selection),
            ));
        }
        if row.default_runtime_mode != Cell::Null {
            expected.push(("defaultRuntimeMode", sent(&row.default_runtime_mode)));
        }
        let shell = project.shell(&identity);
        let fields: Vec<(&str, Value)> = shell
            .as_object()
            .unwrap()
            .iter()
            .map(|(key, value)| (key.as_str(), value.clone()))
            .collect();
        assert_eq!(fields, expected, "{row:?}");
    }
}

#[test]
fn invariant_a_column_upstream_would_not_read_refuses_the_row() {
    type Column = fn(&mut ProjectRow) -> &mut Cell;
    // Each column, and whether it may be `NULL`.
    const COLUMNS: &[(Column, bool)] = &[
        (|row| &mut row.project_id, false),
        (|row| &mut row.title, false),
        (|row| &mut row.has_custom_title, false),
        (|row| &mut row.workspace_root, false),
        (|row| &mut row.default_model_selection, true),
        (|row| &mut row.default_thread_env_mode, true),
        (|row| &mut row.auto_pull, false),
        (|row| &mut row.favicon_path, true),
        (|row| &mut row.project_icon, true),
        (|row| &mut row.scripts, false),
        (|row| &mut row.tracked_folders, false),
        (|row| &mut row.pinned_at, true),
        (|row| &mut row.archived_at, true),
        (|row| &mut row.created_at, false),
        (|row| &mut row.updated_at, false),
        (|row| &mut row.fallback_model_selection, true),
        (|row| &mut row.default_runtime_mode, true),
    ];
    let mut draw = Draw::new(0x9202);
    for case in 0..CASES {
        let mut row = row(&mut draw, case);
        let (column, may_be_null) = COLUMNS[case % COLUMNS.len()];
        let null = draw.below(2) == 0;
        *column(&mut row) = if null { Cell::Null } else { Cell::Real(1.5) };
        let expected = if null && may_be_null {
            Ok(())
        } else {
            Err(Unported::Invalid)
        };
        assert_eq!(project(&row).map(|_| ()), expected, "{row:?}");
    }
    // Text that is the wrong kind for its column, or JSON serde would print otherwise.
    for (column, value) in [
        (0, text(" ")),
        (2, Cell::Integer(2)),
        (3, text(" /w ")),
        (4, text(r#"{"model":"m"}"#)),
        (4, text(r#"{ "instanceId":"codex","model":"m"}"#)),
        (5, text("remote")),
        (6, Cell::Integer(-1)),
        (7, text("")),
        (8, text(r#"{"kind":"photo"}"#)),
        (9, text("{}")),
        (10, text("null")),
        (15, text("null")),
    ] {
        let mut row = row(&mut draw, column);
        *COLUMNS[column].0(&mut row) = value;
        assert_eq!(project(&row), Err(Unported::Invalid), "{row:?}");
    }
}
