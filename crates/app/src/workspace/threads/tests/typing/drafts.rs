//! What is typed for a place waits for that place alone.

use super::*;

/// Begins a new thread in `project` of the server `key`.
fn begin(desk: &mut Desk<'_>, key: &str, project: &str) {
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
