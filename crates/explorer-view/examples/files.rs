//! The Files tab on a fake project, without a server:
//! `cargo run -p tern-explorer-view --example files`. The tree lists the fake
//! project's folders as a server would, and its search finds the fake
//! project's paths. A file opened shows its crumbs over the fake project's
//! text of it, with the tree beside it, laid out by `files_tab` as in the
//! app, and the tree's edge resizes it.

use gpui_kit::component::{ActiveTheme as _, Theme, v_flex};
use gpui_kit::*;
use tern_explorer::testing;
use tern_explorer_view::files_tab::{self, FilesPaneResize, ShownFile};
use tern_explorer_view::panel::{FilesEvent, FilesPanel};
use tern_ui::resize::on_release;
use tern_ui::text;

/// The number of the example's one Files tab.
const TAB: u64 = 1;

struct Example {
    files: Entity<FilesPanel>,
    /// The file the tab shows beside its tree, by its path from the folder.
    shown: Option<String>,
    /// The focus the shown file's place tracks.
    file_focus: FocusHandle,
    /// How wide the window is, which the tab lays the tree out in.
    room: Option<Pixels>,
    /// Whether the tree's edge is being dragged.
    dragged: bool,
    /// What the tab last asked for beyond listing and searching.
    asked: Option<String>,
    _events: Subscription,
}

impl Example {
    fn new(window: &mut Window, cx: &mut Context<Self>) -> Self {
        let files = cx.new(|cx| FilesPanel::new(window, cx));
        let events = cx.subscribe(&files, |this, files, event, cx| {
            this.answer(files, event, cx)
        });
        files.update(cx, |panel, cx| {
            panel.set_folder(Some(testing::FOLDER.into()), true, cx);
            panel.set_root_name("tern".into());
        });
        Self {
            files,
            shown: None,
            file_focus: cx.focus_handle(),
            room: None,
            dragged: false,
            asked: None,
            _events: events,
        }
    }

    /// Answers the tab as a server would, from the fake project.
    fn answer(&mut self, files: Entity<FilesPanel>, event: &FilesEvent, cx: &mut Context<Self>) {
        match event {
            FilesEvent::List(listing) => {
                let listing = listing.clone();
                let result = testing::list(&listing.input);
                // Answered after the change that asked, as a server does.
                cx.defer(move |cx| {
                    files.update(cx, |panel, cx| {
                        panel.receive(
                            testing::FOLDER,
                            listing.folder(),
                            listing.ticket,
                            Ok(result),
                            cx,
                        )
                    })
                });
            }
            FilesEvent::Search(ticket, input) => {
                let (ticket, result) = (*ticket, testing::search(input));
                cx.defer(move |cx| {
                    files.update(cx, |panel, cx| {
                        panel.receive_search(testing::FOLDER, ticket, Ok(result), cx)
                    })
                });
            }
            FilesEvent::Open(path) => {
                self.shown = Some(path.clone());
                let path = path.clone();
                // Shown after the change that asked, as the app reads it.
                cx.defer(move |cx| files.update(cx, |panel, cx| panel.show_file(&path, cx)));
                self.asked = None;
            }
            FilesEvent::Folder => {
                self.shown = None;
                self.asked = None;
            }
            // The app keeps it for the next launch; the example keeps nothing.
            FilesEvent::Kept => {}
            FilesEvent::ChangeFolder => self.asked = Some("Change the project's folder".into()),
            FilesEvent::CopyMention(path) => self.asked = Some(format!("Copy a mention of {path}")),
            FilesEvent::AddToChat(path) => self.asked = Some(format!("Add {path} to the chat")),
            FilesEvent::OpenInBrowser(path) => {
                self.asked = Some(format!("Open {path} in a browser tab"))
            }
        }
        cx.notify();
    }
}

impl files_tab::Host for Example {
    fn files_tree(&self, id: u64) -> Option<(Entity<FilesPanel>, bool)> {
        (id == TAB).then(|| (self.files.clone(), self.shown.is_some()))
    }

    fn shown_file(&mut self, id: u64, _: &mut Window, cx: &mut Context<Self>) -> Option<ShownFile> {
        let path = self.shown.as_ref().filter(|_| id == TAB)?;
        let body = div()
            .size_full()
            .p_3()
            .text_xs()
            .text_color(cx.theme().muted_foreground)
            .child(testing::text(path));
        Some(ShownFile {
            actions: Vec::new(),
            notice: None,
            body: body.into_any_element(),
            key_context: "ExampleFile",
            focus: self.file_focus.clone(),
        })
    }

    fn files_tab_room(&self) -> Option<Pixels> {
        self.room
    }

    fn files_pane_dragged(&self) -> bool {
        self.dragged
    }
}

impl Render for Example {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        self.room = Some(window.bounds().size.width);
        let tab = files_tab::render(self, TAB, window, cx);
        let theme = cx.theme();
        v_flex()
            .size_full()
            .bg(theme.background)
            .text_color(theme.foreground)
            .child(on_release(cx.listener(
                |this, _: &FilesPaneResize, _, cx| {
                    this.dragged = false;
                    cx.notify();
                },
            )))
            .child(div().flex_1().min_h_0().children(tab))
            .child(
                div()
                    .flex_none()
                    .h_8()
                    .px_3()
                    .border_t_1()
                    .border_color(theme.border)
                    .text_xs()
                    .text_color(theme.muted_foreground)
                    .child(self.asked.clone().unwrap_or_default()),
            )
            // The tree spans from the pointer to the window's right edge.
            .on_drag_move(cx.listener(
                |this, event: &DragMoveEvent<FilesPaneResize>, window, cx| {
                    this.dragged = true;
                    let right = window.bounds().size.width;
                    this.files.update(cx, |panel, cx| {
                        panel.set_pane_width(right - event.event.position.x, right, cx)
                    });
                    cx.notify();
                },
            ))
    }
}

fn main() {
    gpui_kit::application()
        .with_assets(tern_ui::assets::AppAssets)
        .run(|cx| {
            gpui_kit::init(cx);
            cx.set_global(text::SystemLocale(text::system_locale()));
            cx.set_global(text::ChosenLocale(None));
            let options = WindowOptions {
                window_bounds: Some(WindowBounds::Windowed(Bounds::centered(
                    None,
                    size(px(720.), px(620.)),
                    cx,
                ))),
                ..Default::default()
            };
            let (handle, example) = gpui_kit::open_window(options, cx, |window, cx| {
                tern_ui::theme::install(cx);
                Theme::sync_system_appearance(Some(window), cx);
                cx.new(|cx| Example::new(window, cx))
            })
            .unwrap_or_else(|error| {
                eprintln!(
                    "Could not open the example window. Check your display and try again. {error}"
                );
                std::process::exit(1);
            });
            let _ = handle.update(cx, |_, window, cx| {
                example.update(cx, |example, cx| {
                    let focus = example.files.focus_handle(cx);
                    window.focus(&focus, cx);
                });
            });
            cx.activate(true);
        });
}
