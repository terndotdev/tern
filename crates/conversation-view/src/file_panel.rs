//! A file named in the conversation, shown in a tab of the panel beside it.
//! An SVG shows as the picture it draws, with its code a toggle away.

use std::cell::RefCell;
use std::path::Path;
use std::rc::Rc;
use std::sync::Arc;

use gpui_kit::component::input::{self, Editor, EditorState, InputEvent, Position, RopeExt as _};
use gpui_kit::component::menu::{DropdownMenu as _, PopupMenuItem};
use gpui_kit::component::native_menu::NativeMenu;
use gpui_kit::component::*;
use gpui_kit::*;
use tern_conversation::file_preview::{self, Preview, Unavailable};
use tern_conversation::file_save::SaveTarget;
use tern_conversation::html_images;
use tern_conversation::open_in::{self, FILE_MANAGER, LaunchError};
use tern_core::label_text::composed;
use tern_core::paths;
use tern_core::{RpcError, Unique};
use tern_l10n::by_platform;
use tern_ui::Sends;
use tern_ui::code_block;
use tern_ui::copy_feedback::CopyButton;
use tern_ui::look::Lucide;
use tern_ui::pictures::{self, Decoded, Key, Picture};

use crate::fonts::step;
use crate::images::ImageAsk;

mod minimap;
#[cfg(test)]
mod tests;

use minimap::Minimap;

gpui_kit::actions!(
    file_panel,
    [
        /// Copies the open file's path.
        CopyFilePath,
        /// Copies the open file's path from the thread's folder.
        CopyRelativeFilePath,
        /// Copies `path:line` for the line the cursor is on.
        CopyFilePathWithLine,
        /// Shows the open file in Finder.
        RevealFile,
        /// Opens the file in the app macOS opens it with.
        OpenFileWithDefaultApp,
        /// Switches a picture or markdown between how it looks and its code.
        ToggleFilePreview,
        /// Opens an HTML file in a browser tab beside the conversation.
        OpenFileInBrowserTab,
        /// Wraps long lines of the file's text, or stops wrapping them.
        ToggleWordWrap,
        /// Saves a copy of the file on this Mac, where the user chooses.
        SaveFileCopy,
        /// Opens the file in the preferred editor on the server that read
        /// it.
        OpenInEditor,
        /// Saves the file's edits now, with auto save off or on.
        SaveFile,
        /// Writes the edits over a file that changed on disk since.
        OverwriteFile,
        /// Shows the file as it is on disk now, letting the edits go.
        ReloadFile,
        /// Reads the file again, as a browser tab's refresh loads its page
        /// again, and keeps the edits not saved.
        RefreshFile,
    ]
);

/// What saves an edit: the app's save queue for the file.
pub type Saver = Rc<dyn Fn(&SaveTarget, String, &mut App)>;

/// The key context around a file the panel shows, which Cmd-F finds in.
pub const CONTEXT: &str = "FilePanel";

/// What the app shows with a file beyond its text, in its menu, its header and
/// beside its code.
#[derive(Clone, Default)]
pub struct FileMenu {
    /// Whether the file is inside the thread's folder.
    pub relative: bool,
    /// Whether the file is on this Mac, so Finder and its app can open it.
    pub on_this_mac: bool,
    /// The editors the server that read the file can open it in, when it
    /// has any.
    pub open_in: Option<OpenIn>,
    /// Whether the file is a page a browser tab here can open: an HTML file
    /// on this Mac, where tern has a web view.
    pub browser_tab: bool,
    /// Whether a minimap shows beside the code, as the user set it.
    pub minimap: bool,
    /// Takes a diagram of rendered markdown to the image viewer, where there
    /// is one.
    pub open_viewer: Option<Sends<ImageAsk>>,
}

/// The header's control that opens the file in an editor on the server's
/// machine, as upstream's `OpenInPicker` in a file preview.
#[derive(Clone)]
pub struct OpenIn {
    /// The editors the server has, in upstream's order.
    pub editors: Vec<&'static open_in::Editor>,
    /// The one a click opens.
    pub preferred: &'static open_in::Editor,
    /// Whether the server's file manager can show a file in its folder.
    pub can_reveal: bool,
    /// Makes an editor the preferred one, from the menu.
    pub choose: ChooseEditor,
}

/// What makes the editor with an id the preferred one.
pub type ChooseEditor = Rc<dyn Fn(&'static str, &mut App)>;

/// The server that read a file and the folder it read it in.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FileSource {
    /// The server's origin.
    pub server: String,
    pub cwd: String,
}

/// Where a file was read, and so where a refresh reads it again.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Origin {
    Server(FileSource),
    /// This computer, on which tern reads the files its server does not.
    ThisComputer,
}

/// A refresh of a file, from the press until what it read shows.
#[derive(Debug, Clone, Copy)]
struct Refresh {
    /// The one all the panels of the file share.
    id: Unique,
    /// It was asked for again meanwhile. The read on its way may be from
    /// before the change the user is after, so another one follows it.
    again: bool,
}

/// What a file panel shows: the file as the server read it, and the line the
/// link pointed at.
pub struct FilePanel {
    pub path: SharedString,
    pub line: Option<u32>,
    pub truncated: bool,
    contents: Option<String>,
    editor: Option<Entity<EditorState>>,
    /// The editor every open panel of the same file shows, so an edit in one
    /// is the others' too and none writes back text the others replaced.
    shared: Rc<RefCell<Option<Entity<EditorState>>>>,
    /// How the file shows when it opens.
    preview: Preview,
    /// The SVG to draw, when the file is one the panel can draw.
    picture: Option<SvgSource>,
    /// The SVG that `picture` took the place of, which shows until the new
    /// one is drawn.
    replaced_picture: Option<SvgSource>,
    /// Whether the picture shows rather than its code.
    showing_picture: bool,
    /// Whether the file is markdown the panel can show rendered.
    markdown: bool,
    /// Whether the markdown shows rendered rather than as its code.
    showing_markdown: bool,
    /// Whether long lines wrap.
    word_wrap: bool,
    /// Where an edit is saved, when the file can be: the user may edit it.
    save: Option<(SaveTarget, Saver)>,
    /// Why the last edit could not be saved, while it is not saved.
    save_failure: Option<String>,
    /// Whether the file changed on disk after the edits not saved yet, so
    /// the user chooses which to keep.
    changed_on_disk: bool,
    /// Where the file was read, or none for one that a message carries,
    /// which never changes.
    origin: Option<Origin>,
    /// The refresh under way.
    refresh: Option<Refresh>,
    /// Why the last refresh could not read the file, until one does.
    refresh_failure: Option<String>,
    /// The markdown last shown rendered, as it was and as the text view
    /// reads it in the dark theme or not, so it is not prepared again for
    /// every frame.
    prepared: Option<(String, bool, SharedString)>,
    /// The minimap beside the code, once it showed.
    minimap: Option<Entity<Minimap>>,
    _changes: Option<Subscription>,
}

impl FilePanel {
    pub fn new(path: String, line: Option<u32>, contents: String, truncated: bool) -> Self {
        let preview = file_preview::preview(&path, contents.len(), truncated);
        let picture = (preview == Preview::Picture).then(|| SvgSource::new(&contents));
        let markdown = !truncated && file_preview::is_markdown(&path);
        Self {
            path: path.into(),
            line,
            truncated,
            contents: Some(contents),
            editor: None,
            shared: Rc::default(),
            preview,
            picture,
            replaced_picture: None,
            // A link to a line opens on that line of the code.
            showing_picture: line.is_none(),
            markdown,
            showing_markdown: false,
            word_wrap: false,
            save: None,
            save_failure: None,
            changed_on_disk: false,
            origin: None,
            refresh: None,
            refresh_failure: None,
            prepared: None,
            minimap: None,
            _changes: None,
        }
    }

    /// Notes where the file was read.
    pub fn read_from(mut self, origin: Origin) -> Self {
        self.origin = Some(origin);
        self
    }

    /// Where the file was read, when it can be read again.
    pub fn origin(&self) -> Option<&Origin> {
        self.origin.as_ref()
    }

    /// The server that read the file and the folder it read it in.
    pub fn source(&self) -> Option<&FileSource> {
        match self.origin.as_ref()? {
            Origin::Server(source) => Some(source),
            Origin::ThisComputer => None,
        }
    }

    /// Where the file is: where it was read and its whole path there. Two
    /// panels can name one file by its whole path and by the one from the
    /// folder it was read in.
    pub fn place(&self) -> Option<(Origin, String)> {
        let origin = self.origin.clone()?;
        let path = match &origin {
            Origin::Server(source) if !paths::is_absolute(&self.path) => {
                paths::join(&source.cwd, &self.path)
            }
            Origin::Server(_) | Origin::ThisComputer => self.path.to_string(),
        };
        Some((origin, path))
    }

    /// Lets the user edit the file, each edit going to `saver` for
    /// `target`.
    pub fn editable(mut self, target: SaveTarget, saver: Saver) -> Self {
        self.save = Some((target, saver));
        self
    }

    /// Where an edit is saved, when the user may edit the file.
    pub fn save_target(&self) -> Option<&SaveTarget> {
        self.save.as_ref().map(|(target, _)| target)
    }

    /// Shows the same editor as `other`, an open panel of the same file.
    /// When neither has drawn its editor yet, both start from this panel's
    /// text, the newer read.
    pub fn share_editor(&mut self, other: &mut FilePanel) {
        if other.shared.borrow().is_none() {
            other.contents.clone_from(&self.contents);
        }
        self.shared = other.shared.clone();
    }

    /// Shows the text and the editor of `newer`, a later read of the same
    /// file, in place of its own.
    pub fn take_editor(&mut self, newer: &FilePanel) {
        self.contents.clone_from(&newer.contents);
        self.shared = newer.shared.clone();
        self.preview = newer.preview;
        self.picture.clone_from(&newer.picture);
        self.refresh_failure = None;
        self.leave_editor();
    }

    /// Has the next render take the editor from `shared` and hear its edits
    /// anew.
    fn leave_editor(&mut self) {
        self.editor = None;
        self._changes = None;
    }

    /// Starts the refresh `id`, which reads the file again.
    pub fn start_refresh(&mut self, id: Unique) {
        self.refresh = Some(Refresh { id, again: false });
    }

    /// The refresh under way.
    pub fn refreshing(&self) -> Option<Unique> {
        self.refresh.map(|refresh| refresh.id)
    }

    /// Has the file read once more after the read under way.
    pub fn refresh_again(&mut self) {
        if let Some(refresh) = &mut self.refresh {
            refresh.again = true;
        }
    }

    /// Whether the file is to be read once more, and no more after that.
    pub fn take_refresh_again(&mut self) -> bool {
        self.refresh
            .as_mut()
            .is_some_and(|refresh| std::mem::take(&mut refresh.again))
    }

    /// Ends the refresh, with why it could not read the file when it could
    /// not.
    pub fn end_refresh(&mut self, failure: Option<String>) {
        self.refresh = None;
        self.refresh_failure = failure;
    }

    /// Says no more why the last refresh could not read the file.
    pub fn forget_refresh_failure(&mut self) {
        self.refresh_failure = None;
    }

    /// Shows `text`, the file as it is now, where the panel is: scrolled to
    /// the same place, with the cursor on the same line and column, as its
    /// code or as it looks, and with its lines wrapped or not. `save` says
    /// where an edit goes when the user may edit the file, which can change
    /// with its size.
    pub fn show_text(
        &mut self,
        text: String,
        truncated: bool,
        save: Option<(SaveTarget, Saver)>,
        window: &mut Window,
        cx: &mut App,
    ) {
        self.refresh_failure = None;
        self.truncated = truncated;
        self.preview = file_preview::preview(&self.path, text.len(), truncated);
        let picture = (self.preview == Preview::Picture).then(|| SvgSource::new(&text));
        if picture.as_ref().map(|svg| svg.key) != self.picture.as_ref().map(|svg| svg.key) {
            self.replaced_picture = std::mem::replace(&mut self.picture, picture);
        }
        self.markdown = !truncated && file_preview::is_markdown(&self.path);
        self.showing_markdown &= self.markdown;
        if self.save_target() != save.as_ref().map(|(target, _)| target) {
            self.leave_editor();
        }
        self.save = save;
        let shared = self.shared.borrow().clone();
        match shared {
            Some(editor) => replace_text(&editor, text, window, cx),
            None => self.contents = Some(text),
        }
    }

    /// Shows the editor of `other`, another panel that [`Self::show_text`]
    /// gave the same text, unless it does already.
    pub fn share_refreshed(&mut self, other: &FilePanel) {
        if !Rc::ptr_eq(&self.shared, &other.shared) {
            self.take_editor(other);
        }
    }

    /// Whether the user is composing a character in the file, as in Korean,
    /// which is in its text and not yet an edit.
    pub fn is_composing(&self, window: &mut Window, cx: &mut App) -> bool {
        let editor = self.shared.borrow().clone();
        editor.is_some_and(|editor| {
            editor.update(cx, |editor, cx| {
                editor.marked_text_range(window, cx).is_some()
            })
        })
    }

    /// Says why the last edit could not be saved, or that it was.
    pub fn set_save_failure(&mut self, failure: Option<String>) {
        self.save_failure = failure;
    }

    /// Says that the file changed on disk after the edits not saved yet,
    /// with the choice to overwrite it or reload it, or that it no longer
    /// has to.
    pub fn set_changed_on_disk(&mut self, changed: bool) {
        self.changed_on_disk = changed;
    }

    /// Shows markdown rendered, as the user last chose, unless a link
    /// points at one of its lines.
    pub fn show_rendered(mut self, rendered: bool) -> Self {
        self.showing_markdown = self.markdown && rendered && self.line.is_none();
        self
    }

    /// `text`, the markdown, as the text view reads it in the `dark` theme
    /// or not: its pictures as the theme picks them and the links around
    /// its images kept ([`html_images::prepare`]).
    fn markdown_text(&mut self, text: String, dark: bool) -> SharedString {
        if let Some((last, last_dark, prepared)) = &self.prepared
            && *last == text
            && *last_dark == dark
        {
            return prepared.clone();
        }
        let prepared = SharedString::from(html_images::prepare(&text, dark).into_owned());
        self.prepared = Some((text, dark, prepared.clone()));
        prepared
    }

    /// Switches a picture or markdown between how it looks and its code.
    /// For markdown, says which shows now, to keep for the next file.
    pub fn toggle_preview(&mut self) -> Option<bool> {
        if self.markdown {
            self.showing_markdown = !self.showing_markdown;
            return Some(self.showing_markdown);
        }
        if self.picture.is_some() {
            self.showing_picture = !self.showing_picture;
        }
        None
    }

    /// Whether long lines wrap.
    pub fn wraps_lines(&self) -> bool {
        self.word_wrap
    }

    /// Wraps long lines, or stops wrapping them.
    pub fn toggle_word_wrap(&mut self, window: &mut Window, cx: &mut App) {
        self.word_wrap = !self.word_wrap;
        if let Some(editor) = &self.editor {
            let wrap = self.word_wrap;
            editor.update(cx, |editor, cx| editor.set_soft_wrap(wrap, window, cx));
        }
    }

    /// The file's text as it is now, with the user's edits.
    pub fn text(&self, cx: &App) -> String {
        match self.editor.clone().or_else(|| self.shared.borrow().clone()) {
            Some(editor) => editor.read(cx).value().to_string(),
            None => self.contents.clone().unwrap_or_default(),
        }
    }

    /// Opens the editor's own find over the file, as Cmd-F does with the
    /// cursor in it. A picture that shows, or a file not drawn yet, has no
    /// text to find in, and it does nothing.
    pub fn open_find(&self, window: &mut Window, cx: &mut App) {
        let Some(editor) = &self.editor else {
            return;
        };
        if (self.showing_picture && self.picture.is_some()) || self.showing_markdown {
            return;
        }
        editor.update(cx, |editor, cx| {
            editor.focus(window, cx);
            editor.open_search(false, cx);
        });
    }

    /// The line the cursor is on, counted from one as links count.
    pub fn cursor_line(&self, cx: &App) -> Option<u32> {
        let editor = self.editor.as_ref()?;
        Some(editor.read(cx).cursor_position().line + 1)
    }

    /// The editor that shows the file, made at the first render, which has
    /// the window it needs. Each edit goes to the save queue, when the file
    /// can be saved.
    fn editor(&mut self, window: &mut Window, cx: &mut App) -> Entity<EditorState> {
        if let Some(editor) = &self.editor {
            return editor.clone();
        }
        let shared = self.shared.borrow().clone();
        let editor = match shared {
            Some(editor) => {
                let wrap = self.word_wrap;
                editor.update(cx, |editor, cx| editor.set_soft_wrap(wrap, window, cx));
                editor
            }
            None => self.new_editor(window, cx),
        };
        if let Some((target, saver)) = self.save.clone() {
            self._changes = Some(cx.subscribe(&editor, move |editor, event, cx| {
                if let InputEvent::Change = event {
                    let text = editor.read(cx).value().to_string();
                    saver(&target, text, cx);
                }
            }));
        }
        *self.shared.borrow_mut() = Some(editor.clone());
        self.editor = Some(editor.clone());
        editor
    }

    /// A new editor over the file's text, on the line the link named.
    fn new_editor(&mut self, window: &mut Window, cx: &mut App) -> Entity<EditorState> {
        let contents = self.contents.take().unwrap_or_default();
        let language = language(&self.path);
        let (line, wrap) = (self.line, self.word_wrap);
        cx.new(|cx| {
            let mut editor = EditorState::new(window, cx)
                .soft_wrap(wrap)
                .default_value(contents);
            if let Some(language) = language {
                editor = editor.language(language);
            }
            if let Some(line) = line {
                // Lines count from zero here and from one in links.
                editor.set_cursor_position(Position::new(line.saturating_sub(1), 0), window, cx);
            }
            editor
        })
    }

    /// The file's code in `editor`, with its minimap when the user has it on.
    fn code(
        &mut self,
        editor: Entity<EditorState>,
        file_menu: FileMenu,
        window: &Window,
        cx: &mut App,
    ) -> AnyElement {
        let minimap = file_menu.minimap.then(|| self.minimap(&editor, cx));
        let (readonly, file_menu) = (self.save.is_none(), Rc::new(file_menu));
        let shown = editor.clone();
        let code = move || {
            let (menu_editor, file_menu) = (shown.clone(), file_menu.clone());
            Editor::new(&shown)
                .readonly(readonly)
                .bordered(false)
                .h_full()
                .context_menu(move |menu, _, cx| {
                    let selected = !menu_editor.read(cx).selected_range().is_empty();
                    file_menu_items(menu, selected, &file_menu, cx)
                })
        };
        match minimap {
            Some(minimap) => {
                minimap::beside(minimap, window.current_view(), code).into_any_element()
            }
            None => {
                self.minimap = None;
                // It draws its own again, after one that a minimap drew.
                editor.update(cx, |editor, _| editor.set_scrollbar_renderer(None));
                code().into_any_element()
            }
        }
    }

    /// The minimap of `editor`, which can be another one since the last frame.
    fn minimap(&mut self, editor: &Entity<EditorState>, cx: &mut App) -> Entity<Minimap> {
        if let Some(minimap) = &self.minimap
            && minimap.read(cx).is_of(editor)
        {
            return minimap.clone();
        }
        let language = language(&self.path);
        let minimap = cx.new(|_| Minimap::new(editor.clone(), language));
        self.minimap = Some(minimap.clone());
        minimap
    }

    /// The path the file was read at.
    pub fn path(&self) -> SharedString {
        self.path.clone()
    }

    /// The name its tab shows.
    pub fn label(&self) -> SharedString {
        composed(&self.name()).into_owned().into()
    }

    /// Its name as the file has it, which a copy saves as.
    pub fn name(&self) -> SharedString {
        paths::name(&self.path).map_or_else(|| self.path.clone(), |name| name.to_owned().into())
    }

    /// The file under its header. The header's buttons act through `focus`,
    /// the handle the caller tracks on the element around the file.
    pub fn render(
        &mut self,
        file_menu: FileMenu,
        focus: &FocusHandle,
        window: &mut Window,
        cx: &mut App,
    ) -> AnyElement {
        let t = crate::text::t(cx);
        let detail = match (self.line, self.truncated) {
            (Some(line), true) => (t.file_line_cut_short)(line),
            (Some(line), false) => (t.file_line)(line),
            (None, true) => t.cut_short.into(),
            (None, false) => String::new(),
        };
        let muted = cx.theme().muted_foreground;
        let shown = composed(&self.path);
        let path = if detail.is_empty() {
            shown.into_owned()
        } else {
            format!("{shown}, {detail}")
        };
        let parts = self.render_parts(file_menu, focus, window, cx);
        let header = tern_ui::look::panel_header(cx)
            .child(
                // The tab names the file. Its whole path and line show here.
                div()
                    .flex_1()
                    .min_w_0()
                    .truncate()
                    .text_xs()
                    .text_color(muted)
                    .child(path),
            )
            .children(parts.actions);
        v_flex()
            .size_full()
            .child(header)
            .children(parts.notice)
            .child(div().flex_1().min_h_0().child(parts.body))
            .into_any_element()
    }

    /// The file's pieces, for a surface that lays them out itself: what
    /// goes at the end of its header, the lines under it on what went wrong,
    /// and the file. The actions go through `focus`, which the caller tracks
    /// on an element it draws with them, below the one that handles them.
    pub fn render_parts(
        &mut self,
        mut file_menu: FileMenu,
        focus: &FocusHandle,
        window: &mut Window,
        cx: &mut App,
    ) -> FileParts {
        let t = crate::text::t(cx);
        let open_in = file_menu
            .open_in
            .take()
            .map(|open_in| open_in_control(open_in, focus, cx));
        // The picture as drawn, `None` while it is drawn, or why it cannot be.
        let drawn = match &self.picture {
            Some(svg) if self.showing_picture => match svg.drawn(window, cx) {
                Some(drawn) => {
                    self.replaced_picture = None;
                    Some(drawn)
                }
                None => self
                    .replaced_picture
                    .as_ref()
                    .and_then(|svg| svg.drawn(window, cx)),
            },
            _ => None,
        };
        let (muted, border) = (cx.theme().muted_foreground, cx.theme().border);
        let unavailable = match (self.preview, &drawn) {
            (Preview::Unavailable(why), _) => Some(why),
            (_, Some(Err(why))) => Some(*why),
            _ => None,
        };
        let picture = self.showing_picture && self.picture.is_some() && unavailable.is_none();
        let editor = self.editor(window, cx);
        let refresh = self.origin.is_some().then(|| {
            let reading = self.refresh.is_some();
            let tooltip = if reading {
                t.refreshing_file
            } else {
                t.refresh_file
            };
            let icon = Icon::new(IconName::RotateCw);
            file_action("file-refresh", icon, tooltip, RefreshFile, focus)
                .loading(reading)
                .into_any_element()
        });
        let toggle = if self.markdown {
            let (icon, tooltip) = if self.showing_markdown {
                ("icons/code-xml.svg", t.show_markdown_source)
            } else {
                ("icons/eye.svg", t.show_rendered_markdown)
            };
            Some(
                file_action(
                    "file-preview-toggle",
                    Icon::empty().path(icon),
                    tooltip,
                    ToggleFilePreview,
                    focus,
                )
                .selected(self.showing_markdown)
                .into_any_element(),
            )
        } else {
            (self.picture.is_some() && unavailable.is_none()).then(|| {
                let (icon, tooltip) = if picture {
                    ("icons/code-xml.svg", t.show_source)
                } else {
                    ("icons/eye.svg", t.show_preview)
                };
                file_action(
                    "file-preview-toggle",
                    Icon::empty().path(icon),
                    tooltip,
                    ToggleFilePreview,
                    focus,
                )
                .into_any_element()
            })
        };
        let browser_tab = (file_menu.browser_tab && is_page(&self.path)).then(|| {
            file_action(
                "file-open-in-browser-tab",
                Icon::new(Lucide::Globe),
                t.open_in_browser_tab,
                OpenFileInBrowserTab,
                focus,
            )
            .into_any_element()
        });
        let source = !picture && !self.showing_markdown;
        let wrap = source.then(|| {
            let tooltip = if self.word_wrap {
                t.disable_word_wrap
            } else {
                t.enable_word_wrap
            };
            file_action(
                "file-word-wrap",
                Icon::new(Lucide::TextWrap),
                tooltip,
                ToggleWordWrap,
                focus,
            )
            .selected(self.word_wrap)
            .into_any_element()
        });
        let copied = editor.clone();
        let copy =
            CopyButton::with_action("file-copy-contents", t.copy_contents, move |_, _, cx| {
                let text = copied.read(cx).value().to_string();
                cx.write_to_clipboard(ClipboardItem::new_string(text));
            })
            .into_any_element();
        let save = file_action(
            "file-save-copy",
            Icon::new(Lucide::Download),
            t.save_file,
            SaveFileCopy,
            focus,
        )
        .into_any_element();
        let size = match &drawn {
            Some(Ok(drawn)) if picture => {
                let (width, height) = (drawn.natural.width, drawn.natural.height);
                Some(
                    div()
                        .flex_none()
                        .text_xs()
                        .text_color(muted)
                        .child(format!("{} × {}", width.round(), height.round()))
                        .into_any_element(),
                )
            }
            _ => None,
        };
        let notice_line = |name: &'static str, text: String, color: Hsla| {
            div()
                .debug_selector(move || name.into())
                .flex_none()
                .px_3()
                .py_1p5()
                .border_b_1()
                .border_color(border)
                .text_xs()
                .text_color(color)
                .child(text)
                .into_any_element()
        };
        let notice = match (&self.save_failure, unavailable) {
            _ if self.changed_on_disk => Some(changed_on_disk_line(&self.name(), focus, cx)),
            (Some(why), _) => Some(notice_line(
                "file-save-failure",
                (t.could_not_save_changes)(&self.name(), why),
                cx.theme().danger,
            )),
            (None, Some(why)) => Some(notice_line(
                "file-picture-unavailable",
                match why {
                    Unavailable::CutShort => t.picture_cut_short,
                    Unavailable::TooLarge => t.picture_too_large,
                    Unavailable::Broken => t.picture_broken,
                }
                .to_owned(),
                muted,
            )),
            (None, None) => None,
        };
        let not_refreshed = self.refresh_failure.as_ref().map(|why| {
            let line = (t.could_not_refresh_file)(&self.name(), why);
            notice_line("file-refresh-failure", line, cx.theme().danger)
        });
        let lines: Vec<AnyElement> = notice.into_iter().chain(not_refreshed).collect();
        let notice =
            (!lines.is_empty()).then(|| v_flex().flex_none().children(lines).into_any_element());
        let body = if picture {
            match drawn {
                Some(Ok(drawn)) => picture_view(drawn),
                _ => div()
                    .id("svg-preview-loading")
                    .role(Role::ProgressIndicator)
                    .aria_label(t.rendering_preview)
                    .size_full()
                    .flex()
                    .items_center()
                    .justify_center()
                    .p(px(file_preview::FIT_MARGIN))
                    .child(
                        tern_ui::look::skeleton(tern_ui::look::SkeletonShape::Card, cx)
                            .size_full()
                            .max_w(px(320.))
                            .max_h(px(220.)),
                    )
                    .into_any_element(),
            }
        } else if self.showing_markdown {
            let text = file_preview::mask_front_matter(&editor.read(cx).value());
            let text = self.markdown_text(text, cx.theme().is_dark());
            // Files beside the markdown are read only when it is on this
            // Mac, by its absolute path.
            let local = file_menu.on_this_mac && Path::new(self.path.as_ref()).is_absolute();
            markdown_view(&self.path, text, local, file_menu.open_viewer.clone(), cx)
        } else {
            self.code(editor, file_menu, window, cx)
        };
        FileParts {
            actions: size
                .into_iter()
                .chain(refresh)
                .chain(open_in)
                .chain(browser_tab)
                .chain(toggle)
                .chain(wrap)
                .chain([copy, save])
                .collect(),
            notice,
            body,
        }
    }
}

/// The line over a file that changed on disk after the edits not saved
/// yet, with the buttons that keep one side.
fn changed_on_disk_line(name: &str, focus: &FocusHandle, cx: &App) -> AnyElement {
    let t = crate::text::t(cx);
    let choice = |id: &'static str, label: &'static str| {
        gpui_kit::component::button::Button::new(id)
            .xsmall()
            .outline()
            .label(label)
    };
    h_flex()
        .flex_none()
        .gap_2()
        .px_3()
        .py_1p5()
        .border_b_1()
        .border_color(cx.theme().border)
        .child(
            div()
                .flex_1()
                .min_w_0()
                .text_xs()
                .text_color(cx.theme().warning)
                .child((t.changed_on_disk)(name)),
        )
        .child(
            choice("file-reload", t.reload_file)
                .tooltip(t.reload_file_help)
                .on_click(dispatch_from(focus, ReloadFile)),
        )
        .child(
            choice("file-overwrite", t.overwrite_file)
                .on_click(dispatch_from(focus, OverwriteFile)),
        )
        .into_any_element()
}

/// A button of the file's header that dispatches `action`, as upstream's
/// `FileSurfaceAction`.
fn file_action(
    id: &'static str,
    icon: Icon,
    tooltip: &'static str,
    action: impl Action + Clone,
    focus: &FocusHandle,
) -> gpui_kit::component::button::Button {
    tern_ui::look::icon_button(id, icon, tooltip).on_click(dispatch_from(focus, action))
}

/// Dispatches `action` from the file rather than from what has the focus,
/// which can be nothing, or an editor no longer drawn. Either would keep the
/// action from the workspace that handles it.
fn dispatch_from(
    focus: &FocusHandle,
    action: impl Action + Clone,
) -> impl Fn(&ClickEvent, &mut Window, &mut App) + 'static {
    let focus = focus.clone();
    move |_, window, cx| {
        let (focus, action) = (focus.clone(), action.clone());
        window.defer(cx, move |window, cx| {
            focus.dispatch_action(&action, window, cx)
        });
    }
}

/// The button that opens the file in the preferred editor, then the menu
/// that chooses another, which only makes it the preferred one, as
/// upstream's picker in a toolbar does.
fn open_in_control(open_in: OpenIn, focus: &FocusHandle, cx: &App) -> AnyElement {
    let t = crate::text::t(cx);
    let preferred = open_in.preferred;
    let icon = if preferred.id == FILE_MANAGER {
        Lucide::FolderClosed
    } else {
        Lucide::SquareArrowOutUpRight
    };
    let open = tern_ui::look::icon_button(
        "file-open-in",
        icon,
        (t.open_in_editor)(editor_label(preferred, cx)),
    )
    .disabled(!open_in::can_open(preferred, open_in.can_reveal))
    .on_click(dispatch_from(focus, OpenInEditor));
    let OpenIn {
        editors, choose, ..
    } = open_in;
    let choices =
        tern_ui::look::icon_button("file-choose-editor", Lucide::ChevronDown, t.choose_editor)
            .dropdown_menu_with_anchor(Anchor::TopRight, move |menu, _, cx| {
                editors.iter().fold(menu, |menu, editor| {
                    let (id, choose) = (editor.id, choose.clone());
                    menu.item(
                        PopupMenuItem::new(editor_label(editor, cx))
                            .checked(id == preferred.id)
                            .on_click(move |_, _, cx| choose(id, cx)),
                    )
                })
            });
    h_flex()
        .flex_none()
        .child(open)
        .child(choices)
        .into_any_element()
}

/// The name an editor goes by on this computer: the file manager is
/// Finder on macOS, as upstream names it by the viewer's system.
pub fn editor_label(editor: &open_in::Editor, cx: &App) -> &'static str {
    if editor.id != FILE_MANAGER {
        return editor.label;
    }
    let t = crate::text::t(cx);
    by_platform("Finder", t.file_explorer, t.files_app)
}

/// Why the server could not open the file `name` in `editor`, in words the
/// user reads.
pub fn open_in_refusal(error: &RpcError, editor: &str, name: &str, cx: &App) -> String {
    let t = crate::text::t(cx);
    let launch = match error {
        RpcError::Failed(value) => LaunchError::from_server(value),
        _ => None,
    };
    match launch {
        Some(LaunchError::CommandNotFound { command, .. }) => {
            (t.editor_not_found)(editor, &command)
        }
        Some(LaunchError::UnknownEditor { .. } | LaunchError::UnsupportedEditor { .. }) => {
            (t.editor_unsupported)(editor)
        }
        Some(LaunchError::UnsupportedTarget { .. }) => (t.editor_bad_path)(editor),
        Some(LaunchError::RevealTargetMissing { .. }) => (t.editor_target_missing)(name),
        Some(failure @ LaunchError::EditorSpawn { .. }) => {
            let reason = failure
                .cause()
                .map_or_else(|| failure.message(), str::to_owned);
            (t.editor_failed)(editor, &reason)
        }
        None => (t.editor_failed)(editor, &error.to_string()),
    }
}

/// Why the server would not write a file, in words the user reads.
pub fn save_refusal(error: &RpcError, cx: &App) -> String {
    use tern_protocol::project::{ReadFileError, ReadFileFailure::*};
    let t = crate::text::t(cx);
    let RpcError::Failed(value) = error else {
        return error.to_string();
    };
    match ReadFileError::from_server(value, error.to_string()).failure {
        Some(WorkspacePathOutsideRoot) => t.save_refused_folder.to_owned(),
        Some(ResolvedPathOutsideRoot) => t.save_refused_link.to_owned(),
        Some(OperationFailed | PathNotFile | BinaryFile) => t.save_refused_write.to_owned(),
        None => error.to_string(),
    }
}

/// The markdown at `path`, rendered as the conversation renders it, in a
/// centered column that scrolls, as upstream's `FileMarkdownPreview`. Its
/// images are read by tern, files beside it too when `local`
/// ([`crate::images::markdown_image`]), and its Mermaid fences are drawn
/// as diagrams ([`crate::mermaid`]), which `open` opens.
fn markdown_view(
    path: &SharedString,
    text: SharedString,
    local: bool,
    open: Option<Sends<ImageAsk>>,
    cx: &App,
) -> AnyElement {
    let id = SharedString::from(format!("file-markdown:{path}"));
    let foreground = cx.theme().foreground;
    let code_id = id.clone();
    let diagram_id = id.clone();
    let folder = Path::new(path.as_ref())
        .parent()
        .map(|folder| folder.to_string_lossy().into_owned());
    let view = base::text::TextView::markdown(id, text)
        .image_source(move |uri| crate::images::markdown_image(uri, folder.as_deref(), local))
        .selectable(true)
        .style(tern_ui::markdown_style::chat_style(foreground, cx))
        .list_style(StyleRefinement::default().text_color(foreground))
        // A Mermaid fence is a diagram; the other fences are code.
        .markdown_block_parser(crate::mermaid::parse)
        .markdown_block_parser(code_block::parse)
        .markdown_block_renderer(crate::mermaid::NAME, move |node, window, cx| {
            crate::mermaid::render(&diagram_id, node, open.as_ref(), window, cx)
        })
        .markdown_block_renderer(code_block::NAME, move |node, window, cx| {
            code_block::render(&code_id, node, code_block::Extras::default(), window, cx)
        });
    div()
        .id("file-markdown")
        .size_full()
        .overflow_y_scroll()
        .child(
            div()
                .debug_selector(|| "file-markdown-text".into())
                .mx_auto()
                .max_w(rems(56.))
                .px_6()
                .py_5()
                .text_sm()
                .child(view),
        )
        .into_any_element()
}

/// A file panel's pieces: see [`FilePanel::render_parts`].
pub struct FileParts {
    /// The picture's size, then the buttons for the file.
    pub actions: Vec<AnyElement>,
    /// The lines on what went wrong.
    pub notice: Option<AnyElement>,
    pub body: AnyElement,
}

/// The picture centered in the panel, shrunk to fit and never grown, as
/// upstream's image preview shows one, on the panel's own background.
fn picture_view(drawn: Decoded) -> AnyElement {
    let (width, height) = (drawn.natural.width, drawn.natural.height);
    // Placed over the panel, a picture larger than the panel cannot widen it.
    div()
        .relative()
        .size_full()
        .overflow_hidden()
        .child(
            div()
                .absolute()
                .inset_0()
                .flex()
                .items_center()
                .justify_center()
                .p(px(file_preview::FIT_MARGIN))
                .child(
                    img(ImageSource::Render(drawn.pixels))
                        .debug_selector(|| "svg-preview".into())
                        .w(px(width))
                        .h(px(height))
                        .max_w_full()
                        .max_h_full()
                        .object_fit(ObjectFit::Contain),
                ),
        )
        .into_any_element()
}

/// An SVG's text, and what its drawing is held by: a hash of the text, so
/// there is one drawing of it.
#[derive(Clone)]
struct SvgSource {
    key: Key,
    bytes: Arc<[u8]>,
}

impl SvgSource {
    fn new(text: &str) -> Self {
        Self {
            key: Key::new("svg", text),
            bytes: text.as_bytes().into(),
        }
    }

    /// The picture for the element being drawn, `None` while it is drawn, or
    /// why it cannot be.
    fn drawn(&self, window: &mut Window, cx: &mut App) -> Option<Result<Decoded, Unavailable>> {
        let bytes = self.bytes.clone();
        let picture = drawing(
            self.key,
            window,
            cx,
            |_| async move { Some(bytes.to_vec()) },
        );
        match picture.decoded() {
            None if picture.failed => Some(Err(Unavailable::Broken)),
            drawn => drawn.map(Ok),
        }
    }
}

/// Puts `text` in `editor`, which stays scrolled to the same place with its
/// cursor on the same line and column, as far as the text still goes there.
///
/// Its undo history goes. An undo would bring back what was there before,
/// and auto save would write that over the file on disk.
fn replace_text(editor: &Entity<EditorState>, text: String, window: &mut Window, cx: &mut App) {
    editor.update(cx, |editor, cx| {
        if editor.value() == text {
            return;
        }
        let (cursor, scrolled) = (editor.cursor_position(), editor.scroll_offset());
        editor.set_value(text, window, cx);
        // Not `set_cursor_position`, which takes the focus.
        let at = editor.text().position_to_offset(&cursor);
        editor.set_selected_range(at..at, cx);
        editor.set_scroll_offset(scrolled, cx);
    });
}

/// The drawing of an SVG held by `key`, for the element being drawn. `svg`
/// makes the SVG and it is drawn off the UI thread, so a large or broken one
/// never holds up the window.
pub(crate) fn drawing<S>(
    key: Key,
    window: &mut Window,
    cx: &mut App,
    svg: impl FnOnce(&mut App) -> S,
) -> Picture
where
    S: Future<Output = Option<Vec<u8>>> + Send + 'static,
{
    pictures::draw(key, pictures::ALL, window, cx, |cx| {
        let (renderer, svg) = (cx.svg_renderer(), svg(cx));
        cx.background_spawn(async move {
            let svg = svg.await?;
            step("drawing it", || draw(&renderer, &svg))
        })
    })
}

/// `bytes`, an SVG, drawn at the size it gives, or `None` when it cannot
/// be.
fn draw(renderer: &SvgRenderer, bytes: &[u8]) -> Option<Decoded> {
    // GPUI's parsed SVG keeps its size to itself, so it is read here.
    let own = usvg::Tree::from_data(bytes, &usvg::Options::default())
        .ok()?
        .size();
    let (width, height) = file_preview::raster_size((own.width(), own.height()))?;
    let pixels = size(DevicePixels(width as i32), DevicePixels(height as i32));
    let parsed = renderer.parse_svg(bytes).ok()?;
    Some(Decoded {
        pixels: renderer
            .render_parsed(&parsed, SvgSize::ExactSize(pixels))
            .ok()?,
        natural: size(own.width(), own.height()),
    })
}

fn file_menu_items(menu: NativeMenu, selected: bool, file: &FileMenu, cx: &App) -> NativeMenu {
    let t = crate::text::t(cx);
    let menu = menu
        .menu_with_disabled(t.copy, !selected, Box::new(input::Copy))
        .menu(t.select_all, Box::new(input::SelectAll))
        .separator()
        .menu(t.copy_path, Box::new(CopyFilePath));
    let menu = if file.relative {
        menu.menu(t.copy_relative_path, Box::new(CopyRelativeFilePath))
    } else {
        menu
    };
    let menu = menu.menu(t.copy_path_with_line, Box::new(CopyFilePathWithLine));
    if file.on_this_mac {
        menu.separator()
            .menu(t.reveal_in_finder, Box::new(RevealFile))
            .menu(t.open_with_default_app, Box::new(OpenFileWithDefaultApp))
    } else {
        menu
    }
}

/// The highlighter's name for a file's language, from its extension.
fn language(path: &str) -> Option<&'static str> {
    let extension = Path::new(path).extension()?.to_str()?.to_ascii_lowercase();
    Some(match extension.as_str() {
        "rs" => "rust",
        "ts" | "mts" | "cts" => "typescript",
        "tsx" => "tsx",
        "js" | "mjs" | "cjs" | "jsx" => "javascript",
        "json" => "json",
        "md" | "markdown" => "markdown",
        "toml" => "toml",
        "yaml" | "yml" => "yaml",
        "py" => "python",
        "go" => "go",
        "swift" => "swift",
        "html" => "html",
        "css" => "css",
        "sh" | "bash" | "zsh" => "bash",
        "c" | "h" => "c",
        "cpp" | "cc" | "hpp" => "cpp",
        _ => return None,
    })
}

/// Whether `path` names a page a browser tab shows: an HTML file.
pub fn is_page(path: &str) -> bool {
    let name = path.rsplit(['/', '\\']).next().unwrap_or(path);
    let extension = name.rsplit_once('.').map(|(_, extension)| extension);
    extension.is_some_and(|extension| {
        extension.eq_ignore_ascii_case("html") || extension.eq_ignore_ascii_case("htm")
    })
}

/// Opens a file in the default web browser, even if an editor owns HTML files.
pub fn open_in_browser(path: &Path, window: &mut Window, cx: &mut App) {
    if !crate::desktop::FINDS_BROWSER && is_page(&path.to_string_lossy()) {
        return cx.open_with_system(path);
    }
    let path = path.to_path_buf();
    let failure = crate::text::t(cx).browser_open_failed;
    crate::desktop::launch(window.window_handle(), failure, cx, move |runtime| {
        runtime.block_on(crate::desktop::open_browser(&path))
    });
}
