//! Opening the file the panel shows in an editor on the server that read
//! it, as upstream's `OpenInPicker` and `editorPreferences.ts` do for a file
//! preview: a click opens the preferred editor, the last one the user chose
//! or else the first the server has, and a menu chooses another.

use tern_protocol::editor::{EDITORS, LaunchEditorInput, Position};
pub use tern_protocol::editor::{Editor, FILE_MANAGER, LaunchError};

/// The editors among the ids a server reported, in upstream's order. Ids
/// tern does not know are left out.
pub fn options(available: &[String]) -> Vec<&'static Editor> {
    EDITORS
        .iter()
        .filter(|editor| available.iter().any(|id| id == editor.id))
        .collect()
}

/// The editor a click opens (`usePreferredEditor`): `last`, the one the
/// user chose last, when the server has it, or else the first it has.
pub fn preferred(last: Option<&str>, options: &[&'static Editor]) -> Option<&'static Editor> {
    options
        .iter()
        .find(|editor| Some(editor.id) == last)
        .or(options.first())
        .copied()
}

/// Whether `editor` can open a file: the file manager shows one in its
/// folder only where the server can (`fileManagerActionForPath`), and a
/// folder needs no such support.
pub fn can_open(editor: &Editor, can_reveal: bool) -> bool {
    editor.id != FILE_MANAGER || can_reveal
}

/// What asks the server to open the file at `path` in `editor`, on `line`.
/// An editor opens the exact path, so a name that ends in `:12` stays a
/// name, and a JetBrains IDE opens it in the project at `project_root`. The
/// file manager shows the file in its folder.
pub fn launch_input(
    editor: &Editor,
    path: &str,
    line: Option<u32>,
    project_root: Option<&str>,
) -> LaunchEditorInput {
    let file_manager = editor.id == FILE_MANAGER;
    LaunchEditorInput {
        cwd: path.to_owned(),
        editor: editor.id.to_owned(),
        position: (!file_manager).then_some(Position {
            line: line.filter(|&line| line > 0),
            column: None,
        }),
        project_root: project_root
            .filter(|root| !file_manager && !root.trim().is_empty())
            .map(str::to_owned),
        reveal: file_manager.then_some(true),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn ids(editors: &[&Editor]) -> Vec<&'static str> {
        editors.iter().map(|editor| editor.id).collect()
    }

    #[test]
    fn options_follow_upstream_s_order_and_skip_unknown_ids() {
        let available = ["file-manager", "zed", "notepad", "cursor"].map(String::from);
        assert_eq!(ids(&options(&available)), ["cursor", "zed", "file-manager"]);
    }

    #[test]
    fn the_last_choice_wins_while_the_server_has_it() {
        let options = options(&["zed", "vscode"].map(String::from));
        assert_eq!(preferred(Some("zed"), &options).unwrap().id, "zed");
        assert_eq!(preferred(Some("cursor"), &options).unwrap().id, "vscode");
        assert_eq!(preferred(None, &options).unwrap().id, "vscode");
        assert_eq!(preferred(Some("zed"), &[]), None);
    }

    #[test]
    fn the_file_manager_opens_a_file_only_where_the_server_can_show_one() {
        let finder = tern_protocol::editor::find(FILE_MANAGER).unwrap();
        let zed = tern_protocol::editor::find("zed").unwrap();
        assert!(!can_open(finder, false));
        assert!(can_open(finder, true));
        assert!(can_open(zed, false));
    }

    #[test]
    fn an_editor_opens_the_exact_file_on_its_line_and_the_file_manager_shows_it() {
        let idea = tern_protocol::editor::find("idea").unwrap();
        let input = launch_input(idea, "/p/a.rs", Some(4), Some("/p"));
        assert_eq!(
            input.position,
            Some(Position {
                line: Some(4),
                column: None
            })
        );
        assert_eq!(input.project_root.as_deref(), Some("/p"));
        assert_eq!(input.reveal, None);

        let finder = tern_protocol::editor::find(FILE_MANAGER).unwrap();
        let input = launch_input(finder, "/p/a.rs", Some(4), Some("/p"));
        assert_eq!(
            (input.position, input.project_root, input.reveal),
            (None, None, Some(true))
        );
    }
}
