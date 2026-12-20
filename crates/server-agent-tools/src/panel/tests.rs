use super::*;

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

// Making a link on Windows needs Developer Mode or administrator rights.
#[cfg(unix)]
#[test]
fn only_files_in_the_threads_folder_open() {
    let base = tempfile::tempdir().unwrap();
    let folder = base.path().join("project");
    let state = folder.join("state");
    std::fs::create_dir_all(folder.join("src")).unwrap();
    std::fs::create_dir_all(state.join("secrets")).unwrap();
    for file in [
        "project/src/a.rs",
        "project/state/secrets/key",
        "secret.txt",
    ] {
        std::fs::write(base.path().join(file), "text").unwrap();
    }
    let link = |to: &str, at: &str| {
        std::os::unix::fs::symlink(base.path().join(to), folder.join(at)).unwrap();
    };
    link("secret.txt", "out.txt");
    link("project/src/a.rs", "in.rs");
    let server = ServerPaths::own(&folder, &state, None);
    let open = |path: &str| in_folder(path, &folder, &server);

    let found = Ok("src/a.rs".to_owned());
    assert_eq!(open("src/a.rs"), found);
    assert_eq!(open("src/../src/a.rs"), found);
    assert_eq!(open("in.rs"), found);
    assert_eq!(open(folder.join("src/a.rs").to_str().unwrap()), found);

    for path in [
        "../secret.txt",
        "src/../../secret.txt",
        "out.txt",
        "/etc/hosts",
        "missing.rs",
        "state/secrets/key",
    ] {
        assert!(
            open(path).is_err_and(|why| why.contains("not a file in this thread's folder")),
            "{path}"
        );
    }
    assert!(open("src").is_err_and(|why| why.contains("is a folder")));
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
