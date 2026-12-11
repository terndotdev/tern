//! A file named in the conversation, shown in a tab of the panel beside it.
//! An SVG shows as the picture it draws, with its code a toggle away.

use std::hash::{DefaultHasher, Hash, Hasher};
use std::path::Path;
use std::process::Command as Process;
use std::sync::Arc;

use gpui_kit::component::input::{self, Editor, EditorState, Position};
use gpui_kit::component::native_menu::NativeMenu;
use gpui_kit::component::*;
use gpui_kit::*;
use tern_conversation::file_preview::{self, Preview, Unavailable};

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
        /// Switches a picture between how it looks and its code.
        ToggleFilePreview,
    ]
);

/// The key context around a file the panel shows, which Cmd-F finds in.
pub const CONTEXT: &str = "FilePanel";

/// What the file panel's menu offers beyond its text.
#[derive(Debug, Clone, Copy, Default)]
pub struct FileMenu {
    /// Whether the file is inside the thread's folder.
    pub relative: bool,
    /// Whether the file is on this Mac, so Finder and its app can open it.
    pub on_this_mac: bool,
}

/// What a file panel shows: the file as the server read it, and the line the
/// link pointed at.
pub struct FilePanel {
    pub path: SharedString,
    pub line: Option<u32>,
    pub truncated: bool,
    contents: Option<String>,
    editor: Option<Entity<EditorState>>,
    /// How the file shows when it opens.
    preview: Preview,
    /// The SVG to draw, when the file is one the panel can draw.
    picture: Option<SvgSource>,
    /// Whether the picture shows rather than its code.
    showing_picture: bool,
}

impl FilePanel {
    pub fn new(path: String, line: Option<u32>, contents: String, truncated: bool) -> Self {
        let preview = file_preview::preview(&path, contents.len(), truncated);
        let picture = (preview == Preview::Picture).then(|| SvgSource::new(&contents));
        Self {
            path: path.into(),
            line,
            truncated,
            contents: Some(contents),
            editor: None,
            preview,
            picture,
            // A link to a line opens on that line of the code.
            showing_picture: line.is_none(),
        }
    }

    /// Switches a picture between how it looks and its code.
    pub fn toggle_preview(&mut self) {
        if self.picture.is_some() {
            self.showing_picture = !self.showing_picture;
        }
    }

    /// Opens the editor's own find over the file, as Cmd-F does with the
    /// cursor in it. A picture that shows, or a file not drawn yet, has no
    /// text to find in, and it does nothing.
    pub fn open_find(&self, window: &mut Window, cx: &mut App) {
        let Some(editor) = &self.editor else {
            return;
        };
        if self.showing_picture && self.picture.is_some() {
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

    /// The read-only editor that shows the file, made at the first render,
    /// which has the window it needs.
    fn editor(&mut self, window: &mut Window, cx: &mut App) -> Entity<EditorState> {
        if let Some(editor) = &self.editor {
            return editor.clone();
        }
        let contents = self.contents.take().unwrap_or_default();
        let language = language(&self.path);
        let line = self.line;
        let editor = cx.new(|cx| {
            let mut editor = EditorState::new(window, cx).default_value(contents);
            if let Some(language) = language {
                editor = editor.language(language);
            }
            if let Some(line) = line {
                // Lines count from zero here and from one in links.
                editor.set_cursor_position(Position::new(line.saturating_sub(1), 0), window, cx);
            }
            editor
        });
        self.editor = Some(editor.clone());
        editor
    }

    /// The name its tab shows.
    pub fn name(&self) -> SharedString {
        Path::new(self.path.as_ref()).file_name().map_or_else(
            || self.path.clone(),
            |name| name.to_string_lossy().into_owned().into(),
        )
    }

    pub fn render(&mut self, file_menu: FileMenu, window: &mut Window, cx: &mut App) -> AnyElement {
        let t = crate::text::t(cx);
        let detail = match (self.line, self.truncated) {
            (Some(line), true) => (t.file_line_cut_short)(line),
            (Some(line), false) => (t.file_line)(line),
            (None, true) => t.cut_short.into(),
            (None, false) => String::new(),
        };
        let muted = cx.theme().muted_foreground;
        let path = if detail.is_empty() {
            self.path.to_string()
        } else {
            format!("{}, {detail}", self.path)
        };
        let parts = self.render_parts(file_menu, window, cx);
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
    /// goes at the end of its header, the line on why a picture cannot
    /// show, and the file.
    pub fn render_parts(
        &mut self,
        file_menu: FileMenu,
        window: &mut Window,
        cx: &mut App,
    ) -> FileParts {
        let t = crate::text::t(cx);
        // The picture as drawn, `None` while it is drawn, or why it cannot be.
        let drawn = match &self.picture {
            Some(source) if self.showing_picture => window
                .use_asset::<SvgPicture>(source, cx)
                .map(|drawn| drawn.ok_or(Unavailable::Broken)),
            _ => None,
        };
        let (muted, border) = (cx.theme().muted_foreground, cx.theme().border);
        let unavailable = match (self.preview, &drawn) {
            (Preview::Unavailable(why), _) => Some(why),
            (_, Some(Err(why))) => Some(*why),
            _ => None,
        };
        let picture = self.showing_picture && self.picture.is_some() && unavailable.is_none();
        let toggle = (self.picture.is_some() && unavailable.is_none()).then(|| {
            let (icon, tooltip) = if picture {
                ("icons/code-xml.svg", t.show_source)
            } else {
                ("icons/eye.svg", t.show_preview)
            };
            tern_ui::look::icon_button("file-preview-toggle", Icon::empty().path(icon), tooltip)
                .on_click(|_, window, cx| window.dispatch_action(Box::new(ToggleFilePreview), cx))
                .into_any_element()
        });
        let size = match &drawn {
            Some(Ok(drawn)) if picture => {
                let (width, height) = drawn.natural;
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
        let notice = unavailable.map(|why| {
            div()
                .flex_none()
                .px_3()
                .py_1p5()
                .border_b_1()
                .border_color(border)
                .text_xs()
                .text_color(muted)
                .child(match why {
                    Unavailable::CutShort => t.picture_cut_short,
                    Unavailable::TooLarge => t.picture_too_large,
                    Unavailable::Broken => t.picture_broken,
                })
                .into_any_element()
        });
        let body = if picture {
            match drawn {
                Some(Ok(drawn)) => picture_view(drawn),
                _ => tern_ui::look::loading_state(t.loading, cx).into_any_element(),
            }
        } else {
            let editor = self.editor(window, cx);
            let menu_editor = editor.clone();
            Editor::new(&editor)
                .readonly(true)
                .bordered(false)
                .h_full()
                .context_menu(move |menu, _, cx| {
                    let selected = !menu_editor.read(cx).selected_range().is_empty();
                    file_menu_items(menu, selected, file_menu, cx)
                })
                .into_any_element()
        };
        FileParts {
            actions: size.into_iter().chain(toggle).collect(),
            notice,
            body,
        }
    }
}

/// A file panel's pieces: see [`FilePanel::render_parts`].
pub struct FileParts {
    /// The picture's size and the switch between it and its code.
    pub actions: Vec<AnyElement>,
    pub notice: Option<AnyElement>,
    pub body: AnyElement,
}

/// The picture centered in the panel, shrunk to fit and never grown, as
/// upstream's image preview shows one, on the panel's own background.
fn picture_view(drawn: Drawn) -> AnyElement {
    let (width, height) = drawn.natural;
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
                    img(ImageSource::Render(drawn.image))
                        .w(px(width))
                        .h(px(height))
                        .max_w_full()
                        .max_h_full()
                        .object_fit(ObjectFit::Contain),
                ),
        )
        .into_any_element()
}

/// An SVG's text, known by its hash so GPUI keeps one drawing of it.
#[derive(Clone)]
struct SvgSource {
    id: u64,
    bytes: Arc<[u8]>,
}

impl SvgSource {
    fn new(text: &str) -> Self {
        let mut hasher = DefaultHasher::new();
        text.hash(&mut hasher);
        Self {
            id: hasher.finish(),
            bytes: text.as_bytes().into(),
        }
    }
}

impl Hash for SvgSource {
    fn hash<H: Hasher>(&self, state: &mut H) {
        self.id.hash(state);
    }
}

/// An SVG drawn for the panel, and its size in points.
#[derive(Clone)]
struct Drawn {
    image: Arc<RenderImage>,
    natural: (f32, f32),
}

/// Draws an SVG off the UI thread, so a large or broken one never holds up
/// the window. `None` when it cannot be drawn.
struct SvgPicture;

impl Asset for SvgPicture {
    type Source = SvgSource;
    type Output = Option<Drawn>;

    fn load(
        source: SvgSource,
        cx: &mut App,
    ) -> impl Future<Output = Option<Drawn>> + Send + 'static {
        let renderer = cx.svg_renderer();
        async move { draw(&renderer, &source.bytes) }
    }
}

fn draw(renderer: &SvgRenderer, bytes: &[u8]) -> Option<Drawn> {
    // GPUI's parsed SVG keeps its size to itself, so it is read here.
    let size = usvg::Tree::from_data(bytes, &usvg::Options::default())
        .ok()?
        .size();
    let natural = (size.width(), size.height());
    let (width, height) = file_preview::raster_size(natural)?;
    let pixels = gpui_kit::size(DevicePixels(width as i32), DevicePixels(height as i32));
    let parsed = renderer.parse_svg(bytes).ok()?;
    let image = renderer
        .render_parsed(&parsed, SvgSize::ExactSize(pixels))
        .ok()?;
    Some(Drawn { image, natural })
}

fn file_menu_items(menu: NativeMenu, selected: bool, file: FileMenu, cx: &App) -> NativeMenu {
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

/// Opens `path` in the default web browser. macOS has no command for the
/// browser itself, so this asks Launch Services which app opens web pages.
pub fn open_in_browser(path: &Path) {
    let browser = Process::new("/usr/bin/osascript")
        .args([
            "-l",
            "JavaScript",
            "-e",
            "ObjC.import('AppKit'); $.NSWorkspace.sharedWorkspace.URLForApplicationToOpenURL($.NSURL.URLWithString('https://example.com')).path.js",
        ])
        .output()
        .ok()
        .filter(|output| output.status.success())
        .map(|output| String::from_utf8_lossy(&output.stdout).trim().to_owned())
        .filter(|browser| !browser.is_empty())
        .unwrap_or_else(|| "Safari".to_owned());
    let _ = Process::new("/usr/bin/open")
        .arg("-a")
        .arg(browser)
        .arg(path)
        .spawn();
}
