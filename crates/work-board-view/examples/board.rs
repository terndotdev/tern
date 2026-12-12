//! The work board on fake threads and issues, without a server:
//! `cargo run -p tern-work-board-view --example board`. A click on the heading
//! folds it; a click on a thread selects its row; the filter switches between
//! all issues and the viewer's. Settle, Start thread, Refresh and the links
//! print what they would do.

use std::rc::Rc;

use gpui_kit::component::{ActiveTheme as _, Theme, v_flex};
use gpui_kit::*;
use jiff::Timestamp;
use std::collections::BTreeMap;
use tern_protocol::ids::{ProjectId, ThreadId};
use tern_ui::text;

use tern_protocol::shell::ThreadShell;
use tern_work_board::issues::{Filter, Section};
use tern_work_board::read::Reads;
use tern_work_board::testing;
use tern_work_board::work::{self, WorkRow};
use tern_work_board_view::board::{self, Actions, Board};

struct Example {
    threads: Vec<ThreadShell>,
    rows: Vec<WorkRow>,
    reads: Reads<()>,
    filter: Filter,
    open: bool,
    selected: Option<ThreadId>,
}

impl Render for Example {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let this = cx.weak_entity();
        let on_open = Rc::new(move |id: &ThreadId, _: &mut Window, cx: &mut App| {
            let id = id.clone();
            let _ = this.update(cx, |this, cx| {
                this.selected = Some(id);
                cx.notify();
            });
        });
        let this = cx.weak_entity();
        let on_toggle = Rc::new(move |_: &mut Window, cx: &mut App| {
            let _ = this.update(cx, |this, cx| {
                this.open = !this.open;
                cx.notify();
            });
        });
        let this = cx.weak_entity();
        let filter = Rc::new(move |filter: Filter, _: &mut Window, cx: &mut App| {
            let _ = this.update(cx, |this, cx| {
                this.filter = filter;
                cx.notify();
            });
        });
        let actions = Actions {
            open: on_open,
            toggle: on_toggle,
            settle: Rc::new(|threads, _, _| println!("settle {threads:?}")),
            open_url: Rc::new(|url, _, _| println!("open {url}")),
            start: Rc::new(|number, _, _| println!("start a thread from #{number}")),
            refresh: Rc::new(|_, _| println!("refresh")),
            filter,
            thread_rest: None,
        };
        let project = ProjectId(testing::PROJECT.into());
        let section = Section::of(
            &self.reads,
            self.filter,
            &self.threads,
            &project,
            &BTreeMap::new(),
            <[_]>::first,
        );
        let theme = cx.theme();
        v_flex()
            .size_full()
            .p_2()
            .bg(theme.sidebar)
            .text_color(theme.sidebar_foreground)
            .children(board::board(
                Board {
                    rows: &self.rows,
                    issues: section.as_ref(),
                    open: self.open,
                    selected: self.selected.as_ref(),
                    actions,
                    // The board's own card: the example has no sidebar.
                    thread_card: &|_, _| None,
                },
                cx,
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
                    size(px(300.), px(1000.)),
                    cx,
                ))),
                ..Default::default()
            };
            gpui_kit::open_window(options, cx, |window, cx| {
                tern_ui::theme::install(cx);
                Theme::sync_system_appearance(Some(window), cx);
                let threads = testing::threads(Timestamp::now());
                let mut reads = Reads::default();
                reads.listing = Some(testing::issues());
                cx.new(|_| Example {
                    rows: work::rows(&threads, &ProjectId(testing::PROJECT.into()), <[_]>::first),
                    threads,
                    reads,
                    filter: Filter::All,
                    open: true,
                    selected: None,
                })
            })
            .expect("failed to open the example window");
            cx.activate(true);
        });
}
