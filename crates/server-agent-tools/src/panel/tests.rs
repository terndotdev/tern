use std::path::PathBuf;

use super::*;

/// A thread's folder with the server's own in it, and a folder beside it.
struct Place {
    base: tempfile::TempDir,
    folder: PathBuf,
    server: ServerPaths,
}

impl Place {
    fn new() -> Self {
        let base = tempfile::tempdir().unwrap();
        let folder = base.path().join("project");
        for (inside, file) in [
            ("project/src", "a.rs"),
            ("project/state/secrets", "key"),
            ("outside", "secret.txt"),
        ] {
            let inside = base.path().join(inside);
            std::fs::create_dir_all(&inside).unwrap();
            std::fs::write(inside.join(file), "text").unwrap();
        }
        Self {
            server: ServerPaths::own(&folder, &folder.join("state"), None),
            base,
            folder,
        }
    }

    /// Links a name in the thread's folder to a file or folder.
    fn link(&self, to: &str, at: &str) {
        tern_server_paths::testing::link(&self.base.path().join(to), &self.folder.join(at))
            .unwrap();
    }

    fn open(&self, path: &str) -> Result<String, String> {
        in_folder(path, &self.folder, &self.server)
    }

    fn refuses(&self, path: &str) {
        let why = self.open(path).expect_err(path);
        assert!(
            why.contains("not a file in this thread's folder"),
            "{path}: {why}"
        );
    }
}

#[test]
fn each_tab_takes_only_its_own_inputs() {
    assert_eq!(
        asked(&json!({ "tab": "file", "path": "src/a.rs", "line": 3 })),
        Ok(Asked::Panel(PanelTarget::File {
            path: "src/a.rs".to_owned(),
            line: Some(3),
        }))
    );
    assert!(asked(&json!({ "tab": "file" })).is_err());
    assert!(asked(&json!({ "tab": "changes", "path": "src/a.rs" })).is_err());
    assert!(asked(&json!({ "tab": "preview", "terminalId": "term-1" })).is_err());
    assert!(
        asked(&json!({ "tab": "terminal", "terminalId": "term-1", "newTerminal": true })).is_err()
    );
    // A default passed along means nothing.
    assert_eq!(
        asked(&json!({ "tab": "docker", "newTerminal": false, "path": null })),
        Ok(Asked::Panel(PanelTarget::Docker))
    );
    assert_eq!(
        asked(&json!({ "tab": "preview", "url": "localhost:5173" })),
        Ok(Asked::Preview(json!({ "url": "localhost:5173" })))
    );
}

#[test]
fn only_files_in_the_threads_folder_open() {
    let place = Place::new();
    place.link("outside", "out");
    place.link("project/src", "in");

    let found = Ok("src/a.rs".to_owned());
    let whole = place.folder.join("src/a.rs");
    for path in [
        "src/a.rs",
        "src/../src/a.rs",
        "in/a.rs",
        whole.to_str().unwrap(),
    ] {
        assert_eq!(place.open(path), found, "{path}");
    }
    // Refused for where it is, not for want of a file.
    assert!(place.folder.join("out/secret.txt").is_file());
    for path in [
        "../outside/secret.txt",
        "src/../../outside/secret.txt",
        "out/secret.txt",
        "/etc/hosts",
        "missing.rs",
        "state/secrets/key",
    ] {
        place.refuses(path);
    }
    assert!((place.open("src")).is_err_and(|why| why.contains("is a folder")));
}

#[test]
fn a_linked_file_opens_only_when_it_is_in_the_threads_folder() {
    let place = Place::new();
    place.link("outside/secret.txt", "out.txt");
    place.link("project/state/secrets/key", "key.txt");
    place.link("project/src/a.rs", "in.rs");
    assert_eq!(place.open("in.rs"), Ok("src/a.rs".to_owned()));
    place.refuses("out.txt");
    place.refuses("key.txt");
}

#[test]
fn the_work_board_tab_says_it_is_gone_and_where_its_lists_went() {
    let gone = retired(&json!({ "tab": "work-board" })).expect("a plain answer");
    assert!(gone.contains("no work board"));
    assert!(gone.contains("Pull Requests and Issues pages"));
    assert_eq!(retired(&json!({ "tab": "docker" })), None);
    // The tool no longer offers it.
    let tools: Vec<Value> =
        serde_json::from_str(include_str!("../../fixtures/panel-tools.json")).unwrap();
    assert!(!tools[0].to_string().contains("work-board"));
}
