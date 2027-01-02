//! Opening a file a link in the conversation names in tern: an HTML file in
//! a browser tab, other media in the image viewer or its own app, text in the
//! file panel, from this Mac or from the server as
//! `tern_conversation::file_open` chooses, and the short notice a file that
//! could not open leaves.

use std::path::PathBuf;

use tern_conversation::file_links::{FileLink, OpenHtmlWith};
use tern_conversation::file_open::{self, Opening, ReadError, Refused, Why};
use tern_conversation_view::file_panel::FilePanel;
use tern_conversation_view::images::{
    ImageAsk, ImageHost as _, SentImage, ViewerItem, server_file_key,
};
use tern_conversation_view::notice::{self, FileNotice};
use tern_conversation_view::text::t as conversation_text;
use tern_core::panel::owners::Owner;
use tern_protocol::attachments::CreateAssetUrlInput;
use tern_protocol::project::{ReadFileError, ReadFileResult};

use super::*;
use crate::state::{FileAsked, FileChange};
use crate::thread_view::Opens;

#[cfg(test)]
mod tests;
#[cfg(test)]
mod viewer_tests;

/// `why` the server did not read a file, in words the user reads, or its own
/// `message` for a reason tern does not know.
pub(super) fn unread_reason(why: Why, message: String, cx: &App) -> String {
    let t = conversation_text(cx);
    match why {
        Why::OutsideOnRemote => t.outside_on_remote.to_owned(),
        Why::NotAFile => t.not_a_file.to_owned(),
        Why::NotText => t.not_text.to_owned(),
        Why::Unreadable => t.unreadable.to_owned(),
        Why::Other => message,
    }
}

impl Workspace {
    /// Whether the file at `path`, absolute on the server's machine, is on
    /// this Mac.
    fn is_here(&self, path: &str) -> bool {
        self.on_this_mac() && std::path::Path::new(path).exists()
    }

    /// Opens `file`, an HTML file a link in the thread working in `folder`
    /// names, where the user opens HTML files, or the other way with
    /// `other_way`.
    pub(super) fn open_html_link(
        &mut self,
        file: FileLink,
        folder: Option<String>,
        other_way: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        match prefs::get(cx).open_html_files_with.for_click(other_way) {
            OpenHtmlWith::Tern => self.open_in_tern(file, folder, window, cx),
            OpenHtmlWith::Browser if self.is_here(&file.path) => {
                file_panel::open_in_browser(std::path::Path::new(&file.path), window, cx)
            }
            OpenHtmlWith::Browser => {
                let owner = self.state.panel_owner().clone();
                self.open_as(Opening::BrowserFromServer, file, folder, owner, window, cx)
            }
        }
    }

    /// Opens `file`, which a link in the thread working in `folder` names,
    /// in tern.
    pub(super) fn open_in_tern(
        &mut self,
        file: FileLink,
        folder: Option<String>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let here = self.is_here(&file.path);
        let browser_tab = tern_preview_view::host::SUPPORTED;
        let opening = file_open::opening(&file, folder.as_deref(), here, browser_tab);
        let owner = self.state.panel_owner().clone();
        self.open_as(opening, file, folder, owner, window, cx);
    }

    /// Opens `file`, picked in a Files tab of the thread working in
    /// `folder`: as a link opens it in tern, but an HTML file shows its
    /// source.
    pub(super) fn open_from_files_tab(
        &mut self,
        file: FileLink,
        folder: Option<String>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let here = self.is_here(&file.path);
        let opening = file_open::files_tab_opening(&file.path, folder.as_deref(), here);
        let owner = self.state.panel_owner().clone();
        self.open_as(opening, file, folder, owner, window, cx);
    }

    /// Opens `file` as `opening` says, one that shows in the file panel in `owner`'s.
    fn open_as(
        &mut self,
        opening: Opening,
        file: FileLink,
        folder: Option<String>,
        owner: Owner,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        match opening {
            Opening::ViewerHere => {
                let image = ViewerItem::file(PathBuf::from(&file.path));
                let opens = Opens::Image(ImageAsk::view(image));
                self.open_over((Pane::Main, opens), window, cx);
            }
            Opening::ViewerFromServer => {
                let (Some(backend), Some(thread)) =
                    (self.backend(), self.state.selected().cloned())
                else {
                    return;
                };
                backend.load_media(thread, file.path.clone());
                // Read again each time, as the file may have changed. It loads until its
                // bytes come ([`Self::media_bytes`]).
                let images = self.stage.conversations.main.read(cx).images();
                let key = server_file_key(&file.path);
                images.sent.borrow_mut().insert(key, SentImage::Loading);
                let opens = Opens::Image(ImageAsk::view(ViewerItem::server_file(&file.path)));
                self.open_over((Pane::Main, opens), window, cx);
            }
            Opening::DefaultApp => cx.open_with_system(std::path::Path::new(&file.path)),
            Opening::BrowserFromServer => {
                if let (Some(backend), Some(thread)) =
                    (self.backend(), self.state.selected().cloned())
                {
                    backend.media_url(thread, file.path);
                }
            }
            Opening::TabHere => match self.page_target(&file.path, folder.as_deref()) {
                Ok(page) => self.open_in_preview(page, window, cx),
                // A tab cannot open it, such as one on a network share on
                // Windows.
                Err(_) => self.show_source(file, folder, true, owner, window, cx),
            },
            Opening::TabFromServer => self.ask_for_page(file, folder, owner, window, cx),
            Opening::PanelHere => self.read_here(file, owner, cx),
            Opening::PanelFromServer => {
                // A path that is already absolute needs no folder.
                let cwd = folder.unwrap_or_else(|| "/".into());
                self.read_for_panel_of(owner, cwd, file.path, file.line, cx);
            }
        }
    }

    /// Shows the source of `file`, an HTML file no browser tab opens, in the
    /// file panel, which says why when it cannot read it either.
    fn show_source(
        &mut self,
        file: FileLink,
        folder: Option<String>,
        here: bool,
        owner: Owner,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let opening = file_open::source_opening(&file.path, folder.as_deref(), here);
        self.open_as(opening, file, folder, owner, window, cx);
    }

    /// Asks the server where it serves `file`, an HTML file on its computer,
    /// and opens it there in a browser tab.
    fn ask_for_page(
        &mut self,
        file: FileLink,
        folder: Option<String>,
        owner: Owner,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let (Some(backend), Some(thread)) = (self.backend(), self.state.selected()) else {
            return self.show_source(file, folder, false, owner, window, cx);
        };
        let page = if file_open::inside(&file.path, folder.as_deref()) {
            // This URL also serves what the page loads from the folder.
            CreateAssetUrlInput::workspace_file(thread.as_str(), &file.path)
        } else {
            CreateAssetUrlInput::media_file(thread.as_str(), &file.path)
        };
        let backend = backend.clone();
        let answer = backend.asset_url(page.clone());
        cx.spawn_in(window, async move |this, cx| {
            let url = answer
                .await
                .ok()
                .and_then(Result::ok)
                .map(|url| (url, backend, page));
            let _ = this.update_in(cx, |this, window, cx| {
                this.served_page(url, file, folder, owner, window, cx)
            });
        })
        .detach();
    }

    /// The server said where it serves `file`, which opens in a browser tab
    /// of `owner`'s panel, or that it does not, as an older server, and its
    /// source shows there instead.
    fn served_page(
        &mut self,
        url: Option<(String, Backend, CreateAssetUrlInput)>,
        file: FileLink,
        folder: Option<String>,
        owner: Owner,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        match url {
            Some((url, backend, page)) => {
                self.open_served_in_preview(owner, &file.path, url, (backend, page), window, cx)
            }
            None => self.on_panel_of(owner.clone(), cx, |this, _, cx| {
                this.show_source(file, folder, false, owner, window, cx)
            }),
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
                            FilePanel::new(path.clone(), line, read.contents, read.truncated)
                                .read_from(file_panel::Origin::ThisComputer);
                        this.on_panel_of(owner, cx, |this, slot, cx| {
                            this.open_file(slot, path, panel, cx);
                        });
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

    /// The server on screen read `file`, which `owner`'s panel asked for, or could not.
    pub(super) fn file_came(
        &mut self,
        from: &ServerKey,
        owner: Owner,
        file: FileAsked,
        result: Result<ReadFileResult, ReadFileError>,
        cx: &mut Context<Self>,
    ) {
        let FileAsked { cwd, path, line } = file;
        match result {
            Ok(file) => self.on_panel_of(owner, cx, |this, slot, cx| {
                let read = (cwd.as_str(), path.clone(), line, &file);
                let panel = this.read_file_panel(slot, from, read, cx);
                this.open_file(slot, path, panel, cx);
            }),
            Err(error) => self.file_read_failed(path, line, error, owner, cx),
        }
        cx.notify();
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
        let reason = match file_open::refused(error.failure, &path, self.on_this_mac()) {
            Refused::ReadHere => return self.read_here(FileLink { path, line }, owner, cx),
            Refused::Notice(why) => unread_reason(why, error.message, cx),
        };
        self.show_file_notice(path, reason, cx);
    }

    /// The server sent the bytes of an attachment, or why it could not. They are of a
    /// file that the user opened, if `opening` says so, else of an image.
    pub(super) fn attachment_came(
        &mut self,
        id: String,
        bytes: Result<Vec<u8>, String>,
        opening: Option<OpeningFile>,
        cx: &mut Context<Self>,
    ) {
        if let Some(OpeningFile { name, panel }) = opening {
            self.attachment_opened(name, bytes, panel, cx);
            return;
        }
        // Either conversation may show the image.
        if self
            .stage
            .conversations
            .beside
            .read(cx)
            .open_thread()
            .is_some()
        {
            self.stage.conversations.beside.update(cx, |view, cx| {
                view.attachment_bytes(id.clone(), bytes.clone(), cx)
            });
        }
        self.stage
            .conversations
            .main
            .update(cx, |view, cx| view.attachment_bytes(id, bytes, cx));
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
                self.on_panel_of(owner, cx, |this, slot, cx| {
                    this.open_file(slot, path, panel, cx);
                });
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
        let key = server_file_key(&path).to_string();
        self.stage
            .conversations
            .main
            .update(cx, |view, cx| view.attachment_bytes(key, result, cx));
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
        reason: impl Into<String>,
        cx: &mut Context<Self>,
    ) {
        let reason = reason.into();
        let refused = FileChange::Refused { path, reason };
        self.take(Input::Files(refused), cx);
    }

    /// The notice that a file could not open, over the window's top right.
    pub(super) fn render_file_notice(&self, cx: &mut Context<Self>) -> Option<impl IntoElement> {
        let file = self.state.file_notice()?;
        let file = FileNotice::new(file.path.clone(), file.reason.clone());
        let gone = |()| Input::Files(FileChange::NoticeGone);
        let dismiss = self.sending(gone, |this, gone, _, cx| this.take(gone, cx), cx);
        Some(notice::render(file, move |_, cx| dismiss.send((), cx), cx))
    }
}
