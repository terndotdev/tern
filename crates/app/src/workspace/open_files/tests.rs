//! Where an HTML file opens when no browser tab shows it as a page.

use gpui_kit::{Entity, TestAppContext, VisualTestContext};
use tern_backend::Backend;
use tern_conversation::file_links::FileLink;
use tern_core::Shell;
use tern_core::panel::owners::Owner;
use tern_protocol::ids::ThreadId;

use crate::workspace::test_support::{self, FOLDER, fake_server, open_window, thread};
use crate::workspace::{ServerKey, Workspace};

fn run(test: &str) {
    test_support::run_in_scratch(&format!("{}::{test}", module_path!()));
}

fn id(id: &str) -> ThreadId {
    ThreadId(id.into())
}

fn page(path: String) -> FileLink {
    FileLink { path, line: None }
}

/// Checks that the server was asked for the source of the file at `path` in
/// `folder`, and nothing else, for the panel of the thread `a`.
fn source_asked(
    workspace: &Entity<Workspace>,
    folder: &str,
    path: &str,
    cx: &mut VisualTestContext,
) {
    workspace.update(cx, |this, _| {
        assert_eq!(this.panel_reads.len(), 1);
        let owner = this.take_reader(folder, path, None);
        assert_eq!(owner, Owner::Thread(id("a")));
        assert!(this.panel_reads.is_empty());
    });
}

#[test]
fn a_page_the_server_does_not_serve_shows_its_source() {
    run("not_served_in_scratch");
}

#[gpui_kit::test]
#[ignore = "runs in the subprocess with a scratch home"]
fn not_served_in_scratch(cx: &mut TestAppContext) {
    let (workspace, cx) = open_window(cx);
    let path = format!("{FOLDER}/site/index.html");
    cx.update(|window, cx| {
        workspace.update(cx, |this, cx| {
            this.select(Some(id("a")), cx);
            // The user goes to another thread before the server answers.
            this.select(Some(id("b")), cx);
            let (file, folder) = (page(path.clone()), Some(FOLDER.to_owned()));
            this.served_page(None, file, folder, Owner::Thread(id("a")), window, cx);
            assert_eq!(this.selected, Some(id("b")));
            assert!(this.file_notice.is_none());
        });
    });
    // Its source goes to the panel of the thread that asked.
    source_asked(&workspace, FOLDER, &path, cx);
}

#[test]
fn a_local_file_no_tab_opens_shows_its_source() {
    run("no_tab_opens_in_scratch");
}

#[gpui_kit::test]
#[ignore = "runs in the subprocess with a scratch home"]
fn no_tab_opens_in_scratch(cx: &mut TestAppContext) {
    let (workspace, cx) = open_window(cx);
    // A tab refuses a folder, even one named as a page.
    let folder = std::env::current_dir().unwrap();
    let path = folder.join("site.html");
    std::fs::create_dir(&path).unwrap();
    let (folder, path) = (folder.display().to_string(), path.display().to_string());
    cx.update(|window, cx| {
        workspace.update(cx, |this, cx| {
            let shell = Shell {
                threads: vec![thread("a")],
                synchronized: true,
                ..Default::default()
            };
            let server = fake_server(Backend::record_requests().0, shell, cx);
            let here = ServerKey("ws://127.0.0.1:1".into());
            this.servers.insert(here.clone(), server);
            this.servers.activate(&here);
            assert!(this.on_this_mac());
            this.select(Some(id("a")), cx);
            let file = page(path.clone());
            this.open_html_link(file, Some(folder.clone()), false, window, cx);
            assert!(this.error.is_none());
        });
    });
    source_asked(&workspace, &folder, &path, cx);
}
