//! The Files tab on a fake project, without a server:
//! `cargo run -p tern-explorer-view --example files`. The tree lists the fake
//! project's folders as a server would, and its search finds the fake
//! project's paths. A file opened shows its crumbs over a stand-in for its
//! text, with the tree beside it, as the app lays the tab out.

#![warn(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use gpui_kit::component::{ActiveTheme as _, Theme, h_flex, v_flex};
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;
use tern_explorer::testing;
use tern_explorer_view::panel::{FilesEvent, FilesPanel};
use tern_ui::text;

struct Example {
    files: Entity<FilesPanel>,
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
                let path = path.clone();
                // Shown after the change that asked, as the app reads it.
                cx.defer(move |cx| files.update(cx, |panel, cx| panel.show_file(&path, cx)));
                self.asked = None;
            }
            FilesEvent::Folder => self.asked = None,
            // The app keeps it for the next launch; the example keeps nothing.
            FilesEvent::Kept => {}
            FilesEvent::CopyMention(path) => self.asked = Some(format!("Copy a mention of {path}")),
            FilesEvent::AddToChat(path) => self.asked = Some(format!("Add {path} to the chat")),
            FilesEvent::OpenInBrowser(path) => {
                self.asked = Some(format!("Open {path} in a browser tab"))
            }
        }
        cx.notify();
    }
}

impl Render for Example {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let subheader = self
            .files
            .update(cx, |panel, cx| panel.render_subheader(Vec::new(), cx));
        let panel = self.files.read(cx);
        let file = panel
            .previewing()
            .then(|| panel.location().map(|location| location.path().to_owned()))
            .flatten();
        let (explorer, width) = (panel.explorer_open(), panel.pane_width());
        let theme = cx.theme();
        let body = match file {
            Some(file) => h_flex()
                .size_full()
                .child(
                    div()
                        .flex_1()
                        .min_w_0()
                        .p_3()
                        .text_xs()
                        .text_color(theme.muted_foreground)
                        .child(format!("The text of {file}")),
                )
                .when(explorer, |this| {
                    this.child(
                        div()
                            .flex_none()
                            .w(width)
                            .h_full()
                            .border_l_1()
                            .border_color(theme.border)
                            .child(self.files.clone()),
                    )
                })
                .into_any_element(),
            None => self.files.clone().into_any_element(),
        };
        v_flex()
            .size_full()
            .bg(theme.background)
            .text_color(theme.foreground)
            .children(subheader)
            .child(div().flex_1().min_h_0().child(body))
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
