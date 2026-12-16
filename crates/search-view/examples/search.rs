//! The command palette, the file picker and the Search tab on a fake
//! server's threads and a fake project's files, without a server:
//! `cargo run -p tern-search-view --example search`. The palette opens at
//! launch. The window lists the keys to reopen it and the file picker, which no
//! server answers. The Search tab finds the fake project's lines. A row the
//! user picks only closes the picker.

#![warn(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use gpui_kit::component::{ActiveTheme as _, Theme, h_flex, v_flex};
use gpui_kit::*;
use jiff::Timestamp;
use tern_backend::Backend;
use tern_core::Shell;
use tern_core::shell::Shelves;
use tern_protocol::ids::{ProjectId, ThreadId};
use tern_protocol::shell::ThreadShell;
use tern_search_view::palette::{self, Host, PaletteCommand, PickerTarget};
use tern_search_view::search_panel::{SearchEvent, SearchPanel};
use tern_search_view::text::t;
use tern_search_view::{ToggleCommandPalette, ToggleFilePicker};
use tern_sidebar::{ShellSidebar as _, SidebarSettings, View};
use tern_ui::text;

const PALETTE: (&str, &str) = if cfg!(target_os = "linux") {
    ("ctrl-k", "Ctrl+K: command palette")
} else {
    ("cmd-k", "Cmd-K: command palette")
};
const FILES: (&str, &str) = if cfg!(target_os = "linux") {
    ("ctrl-p", "Ctrl+P: file picker")
} else {
    ("cmd-p", "Cmd-P: file picker")
};

/// The window's content: a note on the left, the Search tab on the right.
struct Example {
    shell: Shell,
    settings: SidebarSettings,
    backend: Backend,
    focus: FocusHandle,
    search: Entity<SearchPanel>,
    _search_events: Subscription,
}

impl Example {
    fn new(window: &mut Window, cx: &mut Context<Self>) -> Self {
        let search = cx.new(|cx| {
            let mut panel = SearchPanel::new(window, cx);
            panel.set_folder(Some(tern_search::testing::FOLDER.to_owned()), cx);
            panel
        });
        let events = cx.subscribe(&search, |this, _, event, cx| this.search_event(event, cx));
        Self {
            shell: tern_sidebar::testing::shell(Timestamp::now()),
            settings: SidebarSettings::default(),
            backend: Backend::unconnected(),
            focus: cx.focus_handle(),
            search,
            _search_events: events,
        }
    }

    /// Answers the Search tab as a server would, from the fake project.
    fn search_event(&mut self, event: &SearchEvent, cx: &mut Context<Self>) {
        if let SearchEvent::Search(ticket, input) = event {
            let result = tern_search::testing::contents(input);
            let ticket = ticket.0;
            self.search
                .update(cx, |panel, cx| panel.receive(ticket, Ok(result), cx));
        }
    }

    fn listing(&self) -> tern_sidebar::Listing {
        self.shell.sidebar(&View {
            settings: &self.settings,
            query: "",
            shelves: Shelves {
                snoozed: true,
                settled: true,
            },
            collapsed: &Default::default(),
            now: Timestamp::now(),
        })
    }
}

impl Host for Example {
    fn palette_commands(&self, cx: &App) -> Vec<PaletteCommand> {
        let t = t(cx);
        vec![
            PaletteCommand {
                label: t.menu_go_to_file.into(),
                keyword: "Go",
                action: Box::new(ToggleFilePicker),
                checked: false,
            },
            PaletteCommand {
                label: t.menu_command_palette.into(),
                keyword: "Edit",
                action: Box::new(ToggleCommandPalette),
                checked: true,
            },
        ]
    }

    fn palette_shell(&self) -> &Shell {
        &self.shell
    }

    fn palette_threads(&self, _: &App) -> Vec<&ThreadShell> {
        self.listing()
            .threads()
            .filter_map(|id| self.shell.threads.iter().find(|thread| &thread.id == id))
            .collect()
    }

    fn jump_threads(&self, _: &App) -> Vec<ThreadId> {
        self.listing().threads().take(9).cloned().collect()
    }

    fn palette_selected(&self) -> Option<&ThreadId> {
        None
    }

    fn palette_focus(&self) -> &FocusHandle {
        &self.focus
    }

    fn palette_backend(&self) -> Option<&Backend> {
        Some(&self.backend)
    }

    fn open_picked_thread(&mut self, _: ThreadId, _: &str, _: &mut Context<Self>) {}

    fn open_picked_project(&mut self, _: ProjectId, _: &mut Context<Self>) {}

    fn open_palette(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        palette::open_palette(cx.weak_entity(), window, cx);
    }

    fn open_file_picker(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let target = PickerTarget {
            cwd: tern_search::testing::FOLDER.to_owned(),
            name: "tern".to_owned(),
        };
        let backend = self.backend.clone();
        palette::open_file_picker(cx.weak_entity(), backend, Some(target), true, window, cx);
    }
}

impl Render for Example {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = cx.theme();
        h_flex()
            .track_focus(&self.focus)
            .size_full()
            .bg(theme.background)
            .text_color(theme.foreground)
            .on_action(cx.listener(|this, _: &ToggleCommandPalette, window, cx| {
                this.open_palette(window, cx);
            }))
            .on_action(cx.listener(|this, _: &ToggleFilePicker, window, cx| {
                this.open_file_picker(window, cx);
            }))
            .child(
                v_flex()
                    .flex_1()
                    .p_4()
                    .gap_2()
                    .text_sm()
                    .text_color(theme.muted_foreground)
                    .child(PALETTE.1)
                    .child(FILES.1),
            )
            .child(
                div()
                    .w(px(380.))
                    .h_full()
                    .border_l_1()
                    .border_color(theme.border)
                    .child(self.search.clone()),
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
            cx.bind_keys([
                KeyBinding::new(PALETTE.0, ToggleCommandPalette, None),
                KeyBinding::new(FILES.0, ToggleFilePicker, None),
            ]);
            let options = WindowOptions {
                window_bounds: Some(WindowBounds::Windowed(Bounds::centered(
                    None,
                    size(px(900.), px(620.)),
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
            // The palette opens over the window's root, which is there now.
            let _ = handle.update(cx, |_, window, cx| {
                example.update(cx, |example, cx| {
                    window.focus(&example.focus, cx);
                    example.open_palette(window, cx);
                });
            });
            cx.activate(true);
        });
}
