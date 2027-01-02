//! What is typed for a place waits for that place alone.

use std::path::PathBuf;
use std::time::Duration;

use gpui_kit::test::TestWindowExt as _;
use tern_composer::composer_attachments::State;

use super::*;

/// Begins a new thread in `project` of the server `key`.
fn begin(desk: &mut Scene<'_>, key: &str, project: &str) {
    desk.update(|this, cx| {
        if !this.servers().is_active(&server(key)) {
            this.switch_to(&server(key), cx);
        }
        this.new_thread(ProjectId(project.into()), cx);
    });
}

#[test]
fn a_new_thread_has_its_draft_by_its_server_and_project() {
    run("drafts::projects_in_scratch");
}

#[gpui_kit::test]
#[ignore = "runs in the subprocess with a scratch home"]
fn projects_in_scratch(cx: &mut TestAppContext) {
    let mut desk = desk(cx);
    let view = desk.main();
    // All of the same title, and one also of the same id on another server.
    desk.update(|this, cx| {
        this.change_shell(
            |shell| {
                let mut twin = shell.projects[0].clone();
                twin.id = ProjectId("twin".into());
                shell.projects.push(twin);
            },
            cx,
        );
        let shell = this.shell().clone();
        this.add_server(&server(OTHER), Backend::unconnected(), shell, cx);
    });
    let places = [(SERVER, "project"), (SERVER, "twin"), (OTHER, "project")];
    for (key, project) in places {
        begin(&mut desk, key, project);
        assert_eq!(desk.shows(&view).0, "", "{project} of {key}");
        desk.type_in(&view, &format!("For {project} of {key}"));
    }

    // Another title makes no other project of it.
    begin(&mut desk, SERVER, "project");
    desk.update(|this, cx| {
        this.change_shell(|shell| shell.projects[0].title = "Renamed".into(), cx);
    });
    for (key, project) in places {
        begin(&mut desk, key, project);
        assert_eq!(desk.shows(&view).0, format!("For {project} of {key}"));
    }
}

#[test]
fn what_was_typed_goes_along_to_a_thread_without_a_project() {
    run("drafts::carried_in_scratch");
}

#[gpui_kit::test]
#[ignore = "runs in the subprocess with a scratch home"]
fn carried_in_scratch(cx: &mut TestAppContext) {
    let mut desk = desk(cx);
    let view = desk.main();
    // The project that stands for none is as any other here.
    desk.update(|this, cx| {
        this.change_shell(
            |shell| {
                let mut none = shell.projects[0].clone();
                none.id = ProjectId("none".into());
                shell.projects.push(none);
            },
            cx,
        );
    });
    let leave_project = |desk: &mut Scene<'_>| {
        let (project, carries) = (ProjectId("none".into()), true);
        desk.update(|this, cx| this.take(Input::Draft { project, carries }, cx));
    };
    begin(&mut desk, SERVER, "project");
    desk.type_in(&view, "Sketch a parser");
    desk.attach(&view, "shot.png");
    leave_project(&mut desk);
    let sketch = ("Sketch a parser".to_owned(), files(&["shot.png"]));
    assert_eq!(desk.shows(&view), sketch);
    begin(&mut desk, SERVER, "project");
    assert_eq!(desk.shows(&view), (String::new(), files(&[])));

    // What waits there already stays, and the other is not lost.
    desk.type_in(&view, "Fix the build");
    leave_project(&mut desk);
    assert_eq!(desk.shows(&view), sketch);
    begin(&mut desk, SERVER, "project");
    assert_eq!(desk.shows(&view).0, "Fix the build");
}

#[test]
fn a_file_is_read_to_its_end_while_a_queued_message_is_edited() {
    run("drafts::file_in_scratch");
}

#[gpui_kit::test]
#[ignore = "runs in the subprocess with a scratch home"]
fn file_in_scratch(cx: &mut TestAppContext) {
    let mut desk = desk(cx);
    let view = desk.main();
    desk.hears("a", [snapshot("a", &queue(&[("first", "One")]))]);
    // That of this process alone.
    let path = std::env::current_dir().unwrap().join("shot.png");
    std::fs::write(&path, png()).unwrap();
    desk.cx.update(|window, cx| {
        view.update(cx, |view, cx| {
            let paths = gpui_kit::ExternalPaths(vec![path].into());
            view.drop_files(&paths, window, cx);
            view.begin_queued_edit(RunId("first".into()), window, cx);
        });
    });
    assert_eq!(desk.shows(&view), ("One".into(), files(&[])));
    desk.cx
        .update(|_, cx| view.update(cx, |view, cx| view.cancel_queued_edit(cx)));
    desk.type_in(&view, "Look");
    // The picture is there with its preview, and goes with the message.
    assert_eq!(desk.shows(&view), ("Look".into(), files(&["shot.png"])));
    desk.press(&view, false);
    assert_eq!(desk.said_once().files, ["shot.png"]);
}

#[test]
fn an_edit_that_the_server_refused_comes_back() {
    run("drafts::refused_in_scratch");
}

#[gpui_kit::test]
#[ignore = "runs in the subprocess with a scratch home"]
fn refused_in_scratch(cx: &mut TestAppContext) {
    let mut desk = desk(cx);
    let view = desk.main();
    desk.update(|this, cx| {
        this.add_server(&server(OTHER), Backend::unconnected(), Shell::default(), cx);
    });
    desk.hears("a", [snapshot("a", &queue(&[("first", "One")]))]);
    for away in [false, true] {
        desk.type_in(&view, "Mine");
        begin_edit(&mut desk, &view, "first");
        desk.type_in(&view, "One, at length");
        desk.press(&view, false);
        assert_eq!(desk.shows(&view).0, "Mine");
        let sent = (desk.sent)();
        let Some(RecordedSaid::Dispatch { command, .. }) = sent.last() else {
            panic!("the edit goes: {sent:?}");
        };
        let refused = Event::CommandFailed(Refused::of(command), REFUSED.into());
        desk.update(|this, cx| {
            if away {
                this.switch_to(&server(OTHER), cx);
            }
            this.receive(&server(SERVER), refused, cx);
            if away {
                this.switch_to(&server(SERVER), cx);
                this.select(Some(id("a")), cx);
            }
        });
        assert_eq!(desk.shows(&view).0, "One, at length\n\nMine", "{away}");
        if !away {
            assert_eq!(desk.failure(&view).as_deref(), Some(REFUSED));
        }
    }
}

#[test]
fn the_files_of_one_project_are_not_offered_in_another() {
    run("drafts::menu_in_scratch");
}

#[gpui_kit::test]
#[ignore = "runs in the subprocess with a scratch home"]
fn menu_in_scratch(cx: &mut TestAppContext) {
    let mut desk = desk(cx);
    let view = desk.main();
    desk.update(|this, cx| {
        this.change_shell(
            |shell| {
                let mut other = shell.projects[0].clone();
                other.id = ProjectId("other".into());
                shell.projects.push(other);
            },
            cx,
        );
    });
    let offers = |desk: &mut Scene<'_>| {
        desk.draw();
        let composer = view.read_with(desk.cx, |view, _| view.composer().clone());
        desk.cx
            .update(|window, cx| composer.read(cx).menu_rows(window, cx))
    };
    for project in ["project", "other"] {
        begin(&mut desk, SERVER, project);
        desk.cx.update(|window, cx| {
            let field = view.read(cx).field(cx);
            field.focus_handle(cx).focus(window, cx);
        });
        desk.type_in(&view, "@notes");
        assert_eq!(offers(&mut desk), Vec::<String>::new(), "{project}");
        desk.cx.executor().advance_clock(Duration::from_secs(1));
        // Only what was asked for is taken.
        desk.update(|this, cx| {
            let found = json!({
                "entries": [{ "path": "notes.md", "kind": "file" }], "truncated": false,
            });
            let found = Event::Entries {
                cwd: this.composer_folder().unwrap(),
                query: "notes".into(),
                result: Ok(serde_json::from_value(found).unwrap()),
            };
            receive(this, found, cx);
        });
        assert_eq!(offers(&mut desk), ["notes.md"], "{project}");
    }
}

#[test]
fn files_that_are_still_read_as_the_user_leaves_are_there_when_they_come_back() {
    run("drafts::leaving_in_scratch");
}

#[gpui_kit::test]
#[ignore = "runs in the subprocess with a scratch home"]
fn leaving_in_scratch(cx: &mut TestAppContext) {
    let mut desk = desk(cx);
    let view = desk.main();
    desk.update(|this, cx| {
        this.add_server(&server(OTHER), Backend::unconnected(), Shell::default(), cx);
    });
    // Those of this process alone. No provider takes the second.
    let folder = std::env::current_dir().unwrap();
    let paths: Vec<_> = ["shot.png", "scan.tiff"]
        .map(|name| folder.join(name))
        .into();
    std::fs::write(&paths[0], png()).unwrap();
    std::fs::write(&paths[1], "").unwrap();
    for to_server in [false, true] {
        desk.type_in(&view, "Look at ");
        let (workspace, paths) = (desk.workspace.clone(), paths.clone());
        desk.cx.update(|window, cx| {
            view.update(cx, |view, cx| {
                let paths = gpui_kit::ExternalPaths(paths.into());
                view.drop_files(&paths, window, cx);
            });
            workspace.update(cx, |this, cx| match to_server {
                true => this.switch_to(&server(OTHER), cx),
                false => this.select(Some(id("b")), cx),
            });
        });
        assert_eq!(desk.shows(&view), (String::new(), files(&[])));
        assert_eq!(desk.attach_error(&view), None);
        desk.update(|this, cx| {
            if to_server {
                this.switch_to(&server(SERVER), cx);
            }
            this.select(Some(id("a")), cx);
        });
        let (text, holds) = desk.shows(&view);
        let both = [
            ("shot.png".to_owned(), true),
            ("scan.tiff".to_owned(), false),
        ];
        assert_eq!(holds, both, "to another server: {to_server}");
        // Each keeps its chip in the text, and the one that failed says so.
        let files = view.update(desk.cx, |view, cx| {
            view.with_files(cx, |files| files.take())
        });
        assert!(files.iter().all(|file| text.contains(&file.chip())));
        assert!(matches!(files[0].state, State::Ready(_)));
        assert!(matches!(files[1].state, State::Failed(_)));
    }
}

#[test]
fn files_go_to_the_conversation_whose_button_asked_for_them() {
    run("drafts::picking_in_scratch");
}

#[gpui_kit::test]
#[ignore = "runs in the subprocess with a scratch home"]
fn picking_in_scratch(cx: &mut TestAppContext) {
    let mut desk = desk(cx);
    let view = desk.main();
    desk.update(|this, cx| {
        this.add_server(&server(OTHER), Backend::unconnected(), Shell::default(), cx);
    });
    // Those of this process alone.
    let folder = std::env::current_dir().unwrap();
    let paths = ["notes.md", "shot.png"].map(|name| folder.join(name));
    std::fs::write(&paths[0], "# Notes").unwrap();
    std::fs::write(&paths[1], png()).unwrap();
    let both = files(&["notes.md", "shot.png"]);
    let asks = |desk: &mut Scene<'_>| {
        desk.cx.update(|window, cx| window.click("attach", cx));
        desk.cx.run_until_parked();
        assert!(desk.cx.did_prompt_for_paths());
    };
    let picks = |desk: &mut Scene<'_>, picked: Option<Vec<PathBuf>>| {
        desk.cx.simulate_path_prompt_response(|_| picked);
        desk.cx.run_until_parked();
    };
    let goes = |desk: &mut Scene<'_>, thread: &str| {
        desk.update(|this, cx| this.select(Some(id(thread)), cx));
        desk.draw();
    };

    // The user stays, or is in another conversation, also of another server.
    for elsewhere in [None, Some(SERVER), Some(OTHER)] {
        goes(&mut desk, "a");
        desk.type_in(&view, "See");
        asks(&mut desk);
        match elsewhere {
            Some(OTHER) => desk.update(|this, cx| this.switch_to(&server(OTHER), cx)),
            Some(_) => goes(&mut desk, "b"),
            None => {}
        }
        desk.draw();
        picks(&mut desk, Some(paths.to_vec()));
        if let Some(elsewhere) = elsewhere {
            assert_eq!(desk.holds(&view), (String::new(), files(&[])));
            assert_eq!(desk.attach_error(&view), None);
            if elsewhere == OTHER {
                desk.update(|this, cx| this.switch_to(&server(SERVER), cx));
            }
            goes(&mut desk, "a");
        }
        let (text, holds) = desk.shows(&view);
        assert_eq!(holds, both, "{elsewhere:?}");
        let chips: String = view.update(desk.cx, |view, cx| {
            view.with_files(cx, |files| {
                let chips = files.items().iter().map(|file| file.chip() + " ");
                chips.collect()
            })
        });
        assert_eq!(text, format!("See {chips}"), "{elsewhere:?}");
        desk.type_in(&view, "");
    }

    // They pick none.
    asks(&mut desk);
    goes(&mut desk, "b");
    picks(&mut desk, None);
    goes(&mut desk, "a");
    assert_eq!(desk.shows(&view), (String::new(), files(&[])));

    // They edit a queued message by then, which takes none and says so.
    desk.hears("a", [snapshot("a", &queue(&[("first", "One")]))]);
    asks(&mut desk);
    begin_edit(&mut desk, &view, "first");
    picks(&mut desk, Some(paths.to_vec()));
    assert_eq!(desk.shows(&view), ("One".into(), files(&[])));
    assert!(desk.attach_error(&view).is_some());
    goes(&mut desk, "b");

    // The conversation is gone by then.
    goes(&mut desk, "a");
    asks(&mut desk);
    goes(&mut desk, "b");
    desk.update(|this, cx| {
        this.change_shell(
            |shell| {
                shell.synchronized = true;
                shell.threads.retain(|thread| thread.id != id("a"));
            },
            cx,
        );
    });
    picks(&mut desk, Some(paths.to_vec()));
    assert_eq!(desk.shows(&view), (String::new(), files(&[])));
    assert_eq!(desk.attach_error(&view), None);
    desk.update(|this, cx| {
        this.change_shell(|shell| shell.threads.push(test_support::thread("a")), cx);
    });
    goes(&mut desk, "a");
    assert_eq!(desk.shows(&view), (String::new(), files(&[])));
}
