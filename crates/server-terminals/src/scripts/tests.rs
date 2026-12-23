use crate::manager::TerminalEvent;
use crate::ports::PortDiscovery;

use super::*;

#[test]
fn resolves_project_scripts_precedence_like_upstream() {
    let project_scripts = vec![ProjectScript {
        id: "s1".into(),
        name: "Setup".into(),
        command: "echo proj".into(),
        icon: "configure".into(),
        run_on_worktree_create: true,
        run_on_settle: None,
        stop_on_settle: None,
        r#async: Some(false),
    }];
    let settings = json!({
        "defaultProjectScripts": [{
            "id": "def",
            "name": "Def",
            "command": "echo def",
            "icon": "configure",
            "runOnWorktreeCreate": true,
        }],
        "projectScriptOverrides": { "p-null": null },
        "projectSettingsOverrides": {
            "p-override": {
                "defaultProjectScripts": [{
                    "id": "ov",
                    "name": "Override",
                    "command": "echo ov",
                    "icon": "configure",
                    "runOnWorktreeCreate": true,
                }]
            }
        }
    });
    assert_eq!(
        resolve_project_scripts(&settings, "p-override", &project_scripts)[0].id,
        "ov"
    );
    assert_eq!(
        resolve_project_scripts(&settings, "p-null", &project_scripts)[0].id,
        "def"
    );
    assert_eq!(
        resolve_project_scripts(&settings, "p-proj", &project_scripts)[0].id,
        "s1"
    );
}

#[tokio::test]
async fn runs_sync_setup_script_and_observes_exit_code() {
    let dir = tempfile::tempdir().unwrap();
    let settings_path = dir.path().join("settings.json");
    let settings = Settings::open(settings_path);
    let worktree = dir.path().join("wt");
    std::fs::create_dir_all(&worktree).unwrap();
    let ports = PortDiscovery::new();
    // The script's shell starts in a scratch home, away from the developer's startup files.
    let home = dir.path().join("home");
    std::fs::create_dir_all(&home).unwrap();
    let terminals = TerminalManager::with_environment(
        dir.path().join("logs"),
        None,
        ports,
        [
            ("HOME".to_owned(), Some(home.to_string_lossy().into_owned())),
            ("XDG_CONFIG_HOME".to_owned(), None),
            ("ZDOTDIR".to_owned(), None),
        ],
    )
    .unwrap();

    let res = run_script(
        &terminals,
        &settings,
        RunScriptInput {
            thread_id: "t-setup".into(),
            project_id: "p-1".into(),
            workspace_root: dir.path().to_string_lossy().into_owned(),
            worktree_path: worktree.to_string_lossy().into_owned(),
            scripts: vec![ProjectScript {
                id: "setup".into(),
                name: "Setup".into(),
                // A script runs in PowerShell on Windows.
                command: if cfg!(windows) {
                    "Set-Content -Path done.txt -Value ok-script -NoNewline"
                } else {
                    "printf ok-script > done.txt"
                }
                .into(),
                icon: "configure".into(),
                run_on_worktree_create: true,
                run_on_settle: None,
                stop_on_settle: None,
                r#async: Some(false),
            }],
            trigger: ScriptTrigger::Setup,
            observe_completion: true,
        },
    )
    .await
    .unwrap();

    assert_eq!(res["status"], "started");
    assert_eq!(res["async"], false);
    assert_eq!(res["exitCode"], 0);
    assert_eq!(
        std::fs::read_to_string(worktree.join("done.txt")).unwrap(),
        "ok-script"
    );
}

#[tokio::test]
async fn quiet_fallback_ignores_events_from_other_terminals() {
    let (tx, mut rx) = tokio::sync::mpsc::unbounded_channel();
    let flood = tokio::spawn(async move {
        for seq in 1..=20 {
            let _ = tx.send(TerminalEvent::Output {
                thread_id: "other-thread".into(),
                terminal_id: "other-term".into(),
                sequence: seq,
                data: "noisy\n".into(),
            });
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
        tokio::time::sleep(Duration::from_millis(200)).await;
    });

    let status = tokio::time::timeout(
        Duration::from_millis(150),
        wait_for_shell_readiness(
            &mut rx,
            "target-thread",
            "target-term",
            Duration::from_millis(40),
        ),
    )
    .await
    .expect("readiness deadline must not be starved by unrelated terminal output");
    assert_eq!(status, "quiet");
    flood.abort();
}

#[tokio::test]
async fn completion_deadline_ignores_events_from_other_terminals() {
    let (tx, mut rx) = tokio::sync::mpsc::unbounded_channel();
    let pattern = Regex::new("__TERN_SETUP_DONE___tok:(-?\\d+)").unwrap();
    // The sentinel arrives with no prompt text after it, so only the deadline can finish.
    tx.send(TerminalEvent::Output {
        thread_id: "target-thread".into(),
        terminal_id: "target-term".into(),
        sequence: 1,
        data: "\n__TERN_SETUP_DONE___tok:0\n".into(),
    })
    .unwrap();
    let flood = tokio::spawn(async move {
        let mut seq = 1;
        loop {
            seq += 1;
            if tx
                .send(TerminalEvent::Output {
                    thread_id: "other-thread".into(),
                    terminal_id: "other-term".into(),
                    sequence: seq,
                    data: "noisy\n".into(),
                })
                .is_err()
            {
                return;
            }
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    });

    let code = tokio::time::timeout(
        Duration::from_millis(500),
        wait_for_completion(
            &mut rx,
            "target-thread",
            "target-term",
            &pattern,
            Duration::from_millis(60),
        ),
    )
    .await
    .expect("completion deadline must not be restarted by unrelated terminal output");
    assert_eq!(code, Some(0));
    flood.abort();
}

#[test]
fn open_snapshot_error_reports_terminal_startup_failure() {
    assert_eq!(open_snapshot_error(&json!({ "status": "running" })), None);
    assert_eq!(
        open_snapshot_error(&json!({ "status": "error", "lastStartupError": "PTY spawn failed" })),
        Some("PTY spawn failed".to_owned())
    );
    assert_eq!(
        open_snapshot_error(&json!({ "status": "error" })),
        Some("Failed to start project script terminal.".to_owned())
    );
}
