//! Opening a file a link in the conversation names in tern: media in the
//! image viewer or its own app, text in the file panel, from this Mac or
//! from the server as `tern_conversation::file_open` chooses, and the short
//! notice a file that could not open leaves.

use std::path::PathBuf;
use std::rc::Rc;

use tern_conversation::file_links::FileLink;
use tern_conversation::file_open::{self, Opening, ReadError, Refused, Why};
use tern_conversation_view::file_panel::FilePanel;
use tern_conversation_view::images::{ImageHost as _, Items, ViewerItem};
use tern_conversation_view::notice::{self, FileNotice};
use tern_conversation_view::text::t as conversation_text;
use tern_core::panel::owners::Owner;
use tern_protocol::project::ReadFileError;

use super::*;

impl Workspace {
    /// Opens `file`, which a link in the thread working in `folder` names,
    /// in tern.
    pub(super) fn open_in_tern(
        &mut self,
        file: FileLink,
        folder: Option<String>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let here = self.on_this_mac() && std::path::Path::new(&file.path).exists();
        let opening = file_open::opening(&file.path, folder.as_deref(), here);
        self.open_as(opening, file, folder, window, cx);
    }

    /// Opens `file`, picked in a Files tab of the thread working in
    /// `folder`: as a link opens it, but an HTML file shows its source.
    pub(super) fn open_from_files_tab(
        &mut self,
        file: FileLink,
        folder: Option<String>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let here = self.on_this_mac() && std::path::Path::new(&file.path).exists();
        let opening = file_open::files_tab_opening(&file.path, folder.as_deref(), here);
        self.open_as(opening, file, folder, window, cx);
    }

    fn open_as(
        &mut self,
        opening: Opening,
        file: FileLink,
        folder: Option<String>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        match opening {
            Opening::ViewerHere => {
                let items: Items = Rc::from([ViewerItem::file(PathBuf::from(&file.path))]);
                self.thread_view
                    .update(cx, |view, cx| view.open_viewer(items, 0, window, cx));
            }
            Opening::ViewerFromServer => {
                let (Some(backend), Some(thread)) = (self.backend(), self.selected.clone()) else {
                    return;
                };
                backend.load_media(thread, file.path.clone());
                self.thread_view.update(cx, |view, cx| {
                    view.open_server_image(&file.path, window, cx)
                });
            }
            Opening::DefaultApp => cx.open_with_system(std::path::Path::new(&file.path)),
            Opening::BrowserFromServer => {
                if let (Some(backend), Some(thread)) = (self.backend(), self.selected.clone()) {
                    backend.media_url(thread, file.path);
                }
            }
            Opening::PanelHere => self.read_here(file, self.panels.on_screen().clone(), cx),
            Opening::PanelFromServer => {
                // A path that is already absolute needs no folder.
                let cwd = folder.unwrap_or_else(|| "/".into());
                self.read_for_panel(cwd, file.path, file.line);
            }
        }
    }

    /// Reads `file` from this Mac, off the UI thread, into `owner`'s panel.
    fn read_here(&mut self, file: FileLink, owner: Owner, cx: &mut Context<Self>) {
        let FileLink { path, line } = file;
        let at = PathBuf::from(&path);
        cx.spawn(async move |this, cx| {
            let read = cx
                .background_spawn(async move { file_open::read_here(&at) })
                .await;
            let _ = this.update(cx, |this, cx| {
                match read {
                    Ok(read) => {
                        let panel =
                            FilePanel::new(path.clone(), line, read.contents, read.truncated);
                        this.on_panel_of(owner, cx, |this, cx| this.open_file(path, panel, cx));
                    }
                    Err(ReadError::Binary) => {
                        let reason = conversation_text(cx).not_text;
                        this.show_file_notice(path, reason, cx);
                    }
                    Err(ReadError::Io(reason)) => this.show_file_notice(path, reason, cx),
                }
                cx.notify();
            });
        })
        .detach();
    }

    /// The server could not read `path` as text, which `owner`'s panel asked
    /// for at `line`. A file it keeps out of reach but this Mac has is read here.
    pub(super) fn file_read_failed(
        &mut self,
        path: String,
        line: Option<u32>,
        error: ReadFileError,
        owner: Owner,
        cx: &mut Context<Self>,
    ) {
        let t = conversation_text(cx);
        let reason = match file_open::refused(error.failure, &path, self.on_this_mac()) {
            Refused::ReadHere => return self.read_here(FileLink { path, line }, owner, cx),
            Refused::Notice(Why::OutsideOnRemote) => t.outside_on_remote.to_owned(),
            Refused::Notice(Why::NotAFile) => t.not_a_file.to_owned(),
            Refused::Notice(Why::NotText) => t.not_text.to_owned(),
            Refused::Notice(Why::Unreadable) => t.unreadable.to_owned(),
            Refused::Notice(Why::Other) => error.message,
        };
        self.show_file_notice(path, reason, cx);
    }

    /// The server sent the bytes of a file a message carries, to show in
    /// `owner`'s panel as upstream opens one in its own, or why it could not.
    /// Its tab goes by its name, as upstream's attachment tab.
    pub(super) fn attachment_opened(
        &mut self,
        path: String,
        result: Result<Vec<u8>, String>,
        owner: Owner,
        cx: &mut Context<Self>,
    ) {
        match result.map(String::from_utf8) {
            Ok(Ok(contents)) => {
                let panel = FilePanel::new(path.clone(), None, contents, false);
                self.on_panel_of(owner, cx, |this, cx| this.open_file(path, panel, cx));
            }
            Ok(Err(_)) => self.show_file_notice(path, conversation_text(cx).not_text, cx),
            Err(error) => self.show_file_notice(path, error, cx),
        }
    }

    /// The server sent the bytes of an image the viewer shows, or why it
    /// could not.
    pub(super) fn media_bytes(
        &mut self,
        path: String,
        result: Result<Vec<u8>, String>,
        cx: &mut Context<Self>,
    ) {
        if let Err(error) = &result {
            self.show_file_notice(path.clone(), error.clone(), cx);
        }
        self.thread_view
            .update(cx, |view, cx| view.server_image_bytes(&path, result, cx));
    }

    /// The server signed a URL for media the browser opens, or said why it
    /// would not.
    pub(super) fn media_url(
        &mut self,
        path: String,
        result: Result<String, String>,
        cx: &mut Context<Self>,
    ) {
        match result {
            Ok(url) => cx.open_url(&url),
            Err(error) => self.show_file_notice(path, error, cx),
        }
    }

    /// Shows that the file at `path` could not open, and why, for a while.
    fn show_file_notice(
        &mut self,
        path: String,
        reason: impl Into<SharedString>,
        cx: &mut Context<Self>,
    ) {
        let expiry = cx.spawn(async move |this, cx| {
            cx.background_executor().timer(notice::SHOWN_FOR).await;
            let _ = this.update(cx, |this, cx| {
                this.file_notice = None;
                cx.notify();
            });
        });
        self.file_notice = Some((FileNotice::new(path, reason), expiry));
        cx.notify();
    }

    /// The notice that a file could not open, over the window's top right.
    pub(super) fn render_file_notice(&self, cx: &mut Context<Self>) -> Option<impl IntoElement> {
        let (file, _) = self.file_notice.as_ref()?;
        let workspace = cx.weak_entity();
        Some(notice::render(
            file,
            move |_, cx| {
                let _ = workspace.update(cx, |this, cx| {
                    this.file_notice = None;
                    cx.notify();
                });
            },
            cx,
        ))
    }
}
