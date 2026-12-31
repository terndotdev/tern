//! A window with a file open whose server answers as the test does.

use gpui_kit::{Context, Entity, TestAppContext, VisualTestContext, px, size};
use serde_json::{Value, json};
use tern_backend::{Backend, Event, RecordedCall};
use tern_connections::servers::ServerKey;
use tern_conversation::file_save::SaveTarget;
use tern_protocol::ids::ThreadId;
use tern_protocol::project::{READ_FILE, ReadFileResult, WRITE_FILE};

use super::{FOLDER, SERVER, Workspace};
use crate::{keymap, prefs};

/// The server's end of a window's calls.
pub(in crate::workspace) struct Server(Box<dyn FnMut() -> Vec<RecordedCall>>);

impl Server {
    /// The end that `calls` come to, as [`Backend::record_calls`] gives them.
    pub(in crate::workspace) fn new(calls: impl FnMut() -> Vec<RecordedCall> + 'static) -> Self {
        Self(Box::new(calls))
    }

    /// Hears only of reads and writes of files, and not what else the window sends as
    /// the user goes elsewhere.
    pub(in crate::workspace) fn of_files(mut self) -> Self {
        Self::new(move || {
            let mut calls = self.sent();
            calls.retain(|call| [READ_FILE, WRITE_FILE].contains(&call.method));
            calls
        })
    }

    /// Everything the window asked for since the test last looked.
    pub(in crate::workspace) fn sent(&mut self) -> Vec<RecordedCall> {
        (self.0)()
    }

    /// The one call the window waits on.
    #[track_caller]
    pub(in crate::workspace) fn call(
        &mut self,
        method: &str,
        cx: &mut VisualTestContext,
    ) -> RecordedCall {
        cx.run_until_parked();
        let mut calls = self.sent();
        let sent: Vec<_> = calls.iter().map(|call| call.method).collect();
        assert_eq!(sent, [method]);
        calls.remove(0)
    }

    /// Lets go of what the window asked for by itself, such as the folders of
    /// a Files tab's tree.
    pub(in crate::workspace) fn skip(&mut self, cx: &mut VisualTestContext) {
        draw(cx);
        self.sent();
    }

    /// Asserts that the window asked for nothing.
    #[track_caller]
    pub(in crate::workspace) fn idle(&mut self, cx: &mut VisualTestContext) {
        cx.run_until_parked();
        assert_eq!(self.sent().len(), 0);
    }

    /// Answers the read the window waits on with `contents`.
    #[track_caller]
    pub(in crate::workspace) fn reads(&mut self, contents: &str, cx: &mut VisualTestContext) {
        self.call(READ_FILE, cx).answer(Ok(file(contents, false)));
        draw(cx);
    }

    /// Takes the write the window waits on, and returns what it wrote.
    #[track_caller]
    pub(in crate::workspace) fn writes(&mut self, cx: &mut VisualTestContext) -> String {
        let write = self.call(WRITE_FILE, cx);
        let written = write.input["contents"].as_str().unwrap().to_owned();
        write.answer(Ok(json!({ "relativePath": "one.rs" })));
        draw(cx);
        written
    }
}

/// A file as the server sends it.
pub(in crate::workspace) fn file(contents: &str, truncated: bool) -> Value {
    json!({
        "relativePath": "one.rs", "contents": contents,
        "truncated": truncated, "readOnly": false,
    })
}

/// A window on the thread `a`, whose server answers as the test does.
pub(in crate::workspace) fn open_window(
    cx: &mut TestAppContext,
) -> (Entity<Workspace>, Server, &mut VisualTestContext) {
    let (workspace, cx) = super::open_window(cx);
    cx.simulate_resize(size(px(1400.), px(800.)));
    let (backend, calls) = Backend::record_calls();
    cx.update(|_, cx| {
        keymap::apply(cx);
        workspace.update(cx, |this, cx| {
            this.answer_by(backend);
            this.select(Some(ThreadId("a".into())), cx);
        });
    });
    let mut server = Server::new(calls);
    server.skip(cx);
    (workspace, server, cx)
}

pub(in crate::workspace) fn draw(cx: &mut VisualTestContext) {
    cx.run_until_parked();
    cx.update(|window, cx| window.draw(cx).clear(cx));
}

/// Opens the file at `path`, as the server reads it with `contents`.
pub(in crate::workspace) fn open(
    this: &mut Workspace,
    path: &str,
    contents: &str,
    cx: &mut Context<Workspace>,
) {
    this.read_for_panel(FOLDER.into(), path.into(), None, cx);
    let read = Event::FileRead {
        cwd: FOLDER.into(),
        path: path.into(),
        line: None,
        result: Ok(ReadFileResult {
            relative_path: "one.rs".into(),
            contents: contents.into(),
            truncated: false,
            read_only: false,
        }),
    };
    this.receive(&ServerKey(SERVER.into()), read, cx);
}

pub(in crate::workspace) fn path() -> String {
    format!("{FOLDER}/one.rs")
}

pub(in crate::workspace) fn target() -> SaveTarget {
    SaveTarget::of_read(SERVER, FOLDER, "one.rs", false, false).unwrap()
}

/// A window with `one.rs` open, whose text is "before".
pub(in crate::workspace) fn open_file(
    cx: &mut TestAppContext,
) -> (Entity<Workspace>, Server, &mut VisualTestContext) {
    let (workspace, server, cx) = open_window(cx);
    workspace.update(cx, |this, cx| open(this, &path(), "before", cx));
    draw(cx);
    (workspace, server, cx)
}

pub(in crate::workspace) fn turn_auto_save_off(cx: &mut VisualTestContext) {
    cx.update(|_, cx| prefs::set_auto_save(false, cx));
}
