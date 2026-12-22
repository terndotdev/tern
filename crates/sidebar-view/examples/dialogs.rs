//! The dialogs that rename and remove a thread and a project, without a
//! server: `cargo run -p tern-sidebar-view --example dialogs`.
//!
//! Each button opens one of them for a fake thread or project. A new title
//! shows on the thread or project at once, and the line under the buttons says
//! what the app would send. Cancel and Esc change nothing.

use gpui_kit::component::button::Button;
use gpui_kit::component::*;
use gpui_kit::*;
use tern_sidebar_view::dialogs;
use tern_ui::text;

/// The window's content: a thread and a project to rename or remove, by
/// their titles.
struct Example {
    thread: SharedString,
    project: SharedString,
    /// What the last dialog's answer would send.
    sent: SharedString,
}

impl Render for Example {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let (thread, project) = (self.thread.clone(), self.project.clone());
        let example = cx.weak_entity();
        // Changes the example as the user answered. It outlives its dialogs.
        let change = move |cx: &mut App, change: &dyn Fn(&mut Example)| {
            let _ = example.update(cx, |this, cx| {
                change(this);
                cx.notify();
            });
        };
        let rename_thread = {
            let (title, change) = (thread.clone(), change.clone());
            move |_: &ClickEvent, window: &mut Window, cx: &mut App| {
                let change = change.clone();
                dialogs::rename_thread(title.clone(), window, cx, move |value, cx| {
                    change(cx, &|this| {
                        this.thread = value.to_owned().into();
                        this.sent = format!("Renamed the thread to “{value}”.").into();
                    });
                });
            }
        };
        let delete_thread = {
            let (title, change) = (thread.clone(), change.clone());
            move |_: &ClickEvent, window: &mut Window, cx: &mut App| {
                let change = change.clone();
                dialogs::delete_thread(title.clone(), window, cx, move |cx| {
                    change(cx, &|this| this.sent = "Deleted the thread.".into());
                });
            }
        };
        let rename_project = {
            let (title, change) = (project.clone(), change.clone());
            move |_: &ClickEvent, window: &mut Window, cx: &mut App| {
                let change = change.clone();
                dialogs::rename_project(title.clone(), window, cx, move |value, cx| {
                    change(cx, &|this| {
                        this.project = value.to_owned().into();
                        this.sent = format!("Renamed the project to “{value}”.").into();
                    });
                });
            }
        };
        let remove_project = {
            let title = project.clone();
            move |_: &ClickEvent, window: &mut Window, cx: &mut App| {
                let change = change.clone();
                dialogs::remove_project(title.clone(), window, cx, move |cx| {
                    change(cx, &|this| this.sent = "Removed the project.".into());
                });
            }
        };
        v_flex()
            .size_full()
            .items_center()
            .justify_center()
            .gap_4()
            .bg(cx.theme().background)
            .text_color(cx.theme().foreground)
            .child(
                h_flex()
                    .gap_2()
                    .child(thread)
                    .child(
                        Button::new("rename-thread")
                            .label("Rename thread…")
                            .on_click(rename_thread),
                    )
                    .child(
                        Button::new("delete-thread")
                            .label("Delete thread…")
                            .on_click(delete_thread),
                    ),
            )
            .child(
                h_flex()
                    .gap_2()
                    .child(project)
                    .child(
                        Button::new("rename-project")
                            .label("Rename project…")
                            .on_click(rename_project),
                    )
                    .child(
                        Button::new("remove-project")
                            .label("Remove project…")
                            .on_click(remove_project),
                    ),
            )
            .child(
                div()
                    .text_sm()
                    .text_color(cx.theme().muted_foreground)
                    .child(self.sent.clone()),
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
                    size(px(720.), px(440.)),
                    cx,
                ))),
                ..Default::default()
            };
            gpui_kit::open_window(options, cx, |window, cx| {
                tern_ui::theme::install(cx);
                Theme::sync_system_appearance(Some(window), cx);
                cx.new(|_| Example {
                    thread: "Sort the archive by date".into(),
                    project: "field-notes".into(),
                    sent: "Nothing sent yet.".into(),
                })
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
