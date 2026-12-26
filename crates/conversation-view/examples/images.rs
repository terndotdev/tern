//! The conversation's images, a code block and the file panel, with no
//! server: `cargo run -p tern-conversation-view --example images`. A click
//! on an image opens the viewer among the others, and a right click opens
//! the image's menu, as in a thread. The answer shows images on a line of
//! their own, right under a label, after a caption, in a table's cells and
//! inside a sentence, read from files the example writes to a folder of its
//! own under the temporary folder, and one whose file is missing. The second
//! file is an SVG, drawn with its code a toggle away.

use std::io::Cursor;
use std::sync::Arc;

use gpui_kit::component::menu::PopupMenu;
use gpui_kit::component::{ActiveTheme as _, Theme, h_flex, v_flex};
use gpui_kit::*;
use tern_conversation::image_viewer::{self as logic, ImageFacts};
use tern_conversation_view::file_panel::{FileMenu, FilePanel, ToggleFilePreview};
use tern_conversation_view::images::{self, ImageHost, Items, SentImages, Source, ViewerItem};
use tern_conversation_view::viewer;
use tern_ui::code_block::{self, Extras};
use tern_ui::text;

/// An answer with a code block and images, as an agent writes one. The
/// images are read from [`answer_folder`].
const ANSWER: &str = "The loop reads each line and prints it:\n\n\
```rust\nfor line in input.lines() {\n    println!(\"{line}\");\n}\n```\n\n\
| | Light | Dark |\n| --- | --- | --- |\n\
| First thread | ![](<light (1).png>) | ![Dark](dark.png) |\n\
| Missing | ![gone.png](gone.png) | ![](gone.png) |\n\n\
See ![](<light (1).png>) here, inside a sentence.\n\n![Dark](dark.png)\n\n\
Before\n![Light](<light (1).png>)\n\n\
After the change, both themes\n![Light](<light (1).png>)\n![Dark](dark.png)\n\n\
A caption, then its screenshot ![Dark](dark.png)\n\n\
![Light](<light (1).png>)\nText on the line after the image.\n";

/// The folder the answer's images are written to and read from.
fn answer_folder() -> std::path::PathBuf {
    std::env::temp_dir().join("tern-images-example")
}

/// Writes the answer's images, a wide light one and a tall dark one. The
/// answer says what cannot be read, so a failure only leaves them missing.
fn write_answer_images() {
    let folder = answer_folder();
    let _ = std::fs::create_dir_all(&folder);
    for (name, width, height, light) in [
        ("light (1).png", 640, 400, true),
        ("dark.png", 300, 400, false),
    ] {
        let image = image::RgbImage::from_fn(width, height, |x, y| {
            let (x, y) = ((x * 255 / width) as u8, (y * 255 / height) as u8);
            if light {
                image::Rgb([235, 200 + x / 8, 160 + y / 4])
            } else {
                image::Rgb([30 + x / 6, 40, 70 + y / 3])
            }
        });
        let _ = image.save(folder.join(name));
    }
}

/// The file the panel shows, as the server reads one.
const FILE: &str = "fn main() {\n    let input = std::io::read_to_string(std::io::stdin()).unwrap();\n    for line in input.lines() {\n        println!(\"{line}\");\n    }\n}\n";

/// An SVG the panel draws, as an agent might write a logo.
const SVG: &str = r##"<svg xmlns="http://www.w3.org/2000/svg" width="240" height="160" viewBox="0 0 240 160">
  <defs>
    <linearGradient id="sky" x1="0" y1="0" x2="1" y2="1">
      <stop offset="0" stop-color="#6366f1"/>
      <stop offset="1" stop-color="#06b6d4"/>
    </linearGradient>
  </defs>
  <rect x="8" y="8" width="224" height="144" rx="24" fill="url(#sky)"/>
  <circle cx="80" cy="80" r="36" fill="#fff" fill-opacity="0.9"/>
  <path d="M140 112 L172 48 L204 112 Z" fill="#fde047"/>
</svg>
"##;

/// The window's content: three images, a code block, and two files.
struct Example {
    items: Items,
    sent: SentImages,
    file: FilePanel,
    svg: FilePanel,
    file_focus: FocusHandle,
    svg_focus: FocusHandle,
    viewer: Option<(Entity<viewer::ImageViewer<Example>>, Subscription)>,
    menu: Option<(Entity<PopupMenu>, Point<Pixels>, Subscription)>,
}

impl Example {
    fn new(cx: &mut Context<Self>) -> Self {
        let items: Vec<ViewerItem> = [(160, "blue.png"), (40, "red.png"), (100, "violet.png")]
            .into_iter()
            .filter_map(|(blue, name)| {
                Some(ViewerItem {
                    name: name.into(),
                    source: Source::Image(sample(blue)?),
                    location: None,
                })
            })
            .collect();
        Self {
            items: items.into(),
            sent: SentImages::default(),
            file: FilePanel::new("/w/tern/src/main.rs".into(), Some(3), FILE.into(), false),
            svg: FilePanel::new("/w/tern/assets/logo.svg".into(), None, SVG.into(), false),
            file_focus: cx.focus_handle(),
            svg_focus: cx.focus_handle(),
            viewer: None,
            menu: None,
        }
    }
}

/// A gradient over `blue`, as a pasted screenshot.
fn sample(blue: u8) -> Option<Arc<Image>> {
    let image = image::RgbImage::from_fn(320, 200, |x, y| {
        image::Rgb([(x * 255 / 320) as u8, (y * 255 / 200) as u8, blue])
    });
    let mut png = Vec::new();
    image
        .write_to(&mut Cursor::new(&mut png), image::ImageFormat::Png)
        .ok()?;
    Some(Arc::new(Image::from_bytes(ImageFormat::Png, png)))
}

impl ImageHost for Example {
    fn open_viewer(
        &mut self,
        items: Items,
        index: usize,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let (sent, host) = (self.sent.clone(), cx.weak_entity());
        let viewer = cx.new(|cx| viewer::ImageViewer::new(items, index, sent, host, cx));
        viewer.read(cx).focus_handle().focus(window, cx);
        let closed = cx.subscribe(&viewer, |this, _, _: &viewer::Close, cx| {
            this.viewer = None;
            cx.notify();
        });
        self.viewer = Some((viewer, closed));
        cx.notify();
    }

    fn open_image_menu(
        &mut self,
        items: Items,
        index: usize,
        in_viewer: bool,
        position: Point<Pixels>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(item) = items.get(index).cloned() else {
            return;
        };
        let groups = logic::menu_items(ImageFacts {
            in_viewer,
            location: item.location.as_ref(),
            folder: None,
            file_here: item.local_file().is_some(),
        });
        let host = cx.weak_entity();
        let menu = PopupMenu::build(window, cx, move |menu, _, cx| {
            images::image_menu(menu, &groups, &items, index, None, &host, cx)
        });
        menu.focus_handle(cx).focus(window, cx);
        let dismissed = cx.subscribe_in(&menu, window, |this, _, _: &DismissEvent, window, cx| {
            this.menu = None;
            if let Some((viewer, _)) = &this.viewer {
                viewer.read(cx).focus_handle().focus(window, cx);
            }
            cx.notify();
        });
        self.menu = Some((menu, position, dismissed));
        cx.notify();
    }

    fn sent_images(&self) -> &SentImages {
        &self.sent
    }
}

impl Render for Example {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let host = cx.weak_entity();
        let (radius, border) = (cx.theme().radius, cx.theme().border);
        let tiles = self.items.iter().enumerate().filter_map(|(index, item)| {
            let Source::Image(image) = &item.source else {
                return None;
            };
            let tile = div()
                .id(("image", index))
                .flex_none()
                .size(px(96.))
                .overflow_hidden()
                .rounded(radius)
                .border_1()
                .border_color(border)
                .child(
                    img(tern_ui::pictures::cover(image, size(px(96.), px(96.))))
                        .size_full()
                        .rounded(radius)
                        .object_fit(ObjectFit::Cover),
                );
            Some(images::viewable(tile, &self.items, index, &host))
        });
        let message: SharedString = "answer".into();
        // The answer's images, drawn as a thread draws them.
        let media = images::MediaContext {
            message: message.clone(),
            text: ANSWER.into(),
            folder: Some(answer_folder().to_string_lossy().into_owned().into()),
            view: host.clone(),
        };
        let answer = base::text::TextView::markdown("answer", ANSWER)
            .selectable(true)
            .style(tern_ui::markdown_style::chat_style(
                cx.theme().foreground,
                cx,
            ))
            .markdown_block_parser(code_block::parse)
            .markdown_block_renderer(code_block::NAME, move |node, window, cx| {
                code_block::render(&message, node, Extras::default(), window, cx)
            })
            .markdown_image_lines(true)
            .plugin(images::InlineMedia::new(media.clone()))
            .markdown_block_parser(images::parse_media)
            .markdown_block_renderer(images::MEDIA, move |node, window, cx| {
                images::render_media(&media, node, window, cx)
            });
        let file = self
            .file
            .render(FileMenu::default(), &self.file_focus, window, cx);
        let svg = self
            .svg
            .render(FileMenu::default(), &self.svg_focus, window, cx);
        h_flex()
            .size_full()
            .on_action(cx.listener(|this, _: &ToggleFilePreview, _, cx| {
                this.svg.toggle_preview();
                cx.notify();
            }))
            .bg(cx.theme().background)
            .text_color(cx.theme().foreground)
            .child(
                v_flex()
                    .id("answer-column")
                    .w(px(480.))
                    .h_full()
                    .p_4()
                    .gap_4()
                    .overflow_y_scroll()
                    .child(h_flex().gap_2().children(tiles))
                    .child(answer),
            )
            .child(
                div()
                    .track_focus(&self.file_focus)
                    .flex_1()
                    .h_full()
                    .border_l_1()
                    .border_color(cx.theme().border)
                    .child(file),
            )
            .child(
                div()
                    .track_focus(&self.svg_focus)
                    .flex_1()
                    .h_full()
                    .border_l_1()
                    .border_color(cx.theme().border)
                    .child(svg),
            )
            .children(
                self.viewer
                    .as_ref()
                    .map(|(viewer, _)| deferred(viewer.clone()).with_priority(viewer::PRIORITY)),
            )
            .children(self.menu.as_ref().map(|(menu, position, _)| {
                deferred(
                    anchored()
                        .position(*position)
                        .snap_to_window_with_margin(px(8.))
                        .child(menu.clone()),
                )
                .with_priority(viewer::PRIORITY + 1)
            }))
    }
}

fn main() {
    gpui_kit::application()
        .with_assets(tern_ui::assets::AppAssets)
        .run(|cx| {
            write_answer_images();
            gpui_kit::init(cx);
            viewer::init(cx);
            cx.set_global(text::SystemLocale(text::system_locale()));
            cx.set_global(text::ChosenLocale(None));
            let options = WindowOptions {
                window_bounds: Some(WindowBounds::Windowed(Bounds::centered(
                    None,
                    size(px(1260.), px(760.)),
                    cx,
                ))),
                ..Default::default()
            };
            gpui_kit::open_window(options, cx, |window, cx| {
                tern_ui::theme::install(cx);
                Theme::sync_system_appearance(Some(window), cx);
                tern_ui::surfaces::apply_backdrop(cx);
                cx.new(Example::new)
            })
            .unwrap_or_else(|error| {
                eprintln!(
                    "Could not open the example window. Check your display and try again. {error}"
                );
                std::process::exit(1);
            });
            cx.activate(true);
        });
}
