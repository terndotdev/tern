//! The wide work board on fake threads, issues and pull requests, without a
//! server, as a right panel tab shows it: `cargo run -p tern-work-board-view
//! --example panel`. A click on an issue or a pull request a thread works on
//! selects its row, and the filter switches between all issues and the
//! viewer's. The rest prints what it would do.

use std::collections::BTreeMap;

use gpui_kit::component::Theme;
use gpui_kit::*;
use jiff::Timestamp;
use tern_protocol::ids::ProjectId;
use tern_protocol::pull_request_list::PullRequestListResult;
use tern_protocol::shell::ThreadShell;
use tern_ui::text;
use tern_work_board::issues::{Filter, Section};
use tern_work_board::pulls;
use tern_work_board::read::Reads;
use tern_work_board::spot::Spot;
use tern_work_board::summary::Summary;
use tern_work_board::testing;
use tern_work_board_view::panel::{Event, Snapshot, WorkBoardPanel};

struct Fake {
    threads: Vec<ThreadShell>,
    reads: Reads<()>,
    pulls: Reads<(), PullRequestListResult>,
}

impl Fake {
    fn snapshot(&self, filter: Filter, selected: Option<tern_protocol::ids::ThreadId>) -> Snapshot {
        let project = ProjectId(testing::PROJECT.into());
        let issues = Section::of(
            &self.reads,
            filter,
            &self.threads,
            &project,
            &BTreeMap::new(),
            <[_]>::first,
        );
        let pulls = pulls::Section::of(&self.pulls, &self.threads, &project, <[_]>::first);
        let listing = self.reads.listing.as_ref();
        Snapshot {
            summary: Summary::of(listing, pulls.as_ref().map(|pulls| pulls.rows.as_slice())),
            issues,
            pulls,
            selected,
            repository: listing.map(|listing| listing.repository.clone()),
        }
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
                    size(px(480.), px(960.)),
                    cx,
                ))),
                ..Default::default()
            };
            gpui_kit::open_window(options, cx, |window, cx| {
                tern_ui::theme::install(cx);
                Theme::sync_system_appearance(Some(window), cx);
                let mut reads = Reads::default();
                reads.listing = Some(testing::issues());
                let mut pulls = Reads::default();
                pulls.listing = Some(testing::pull_requests());
                let fake = Fake {
                    threads: testing::threads(Timestamp::now()),
                    reads,
                    pulls,
                };
                let panel =
                    cx.new(|_| WorkBoardPanel::new(fake.snapshot(Filter::All, None), Spot::Panel));
                let mut filter = Filter::All;
                let mut selected = None;
                cx.subscribe(&panel, move |panel, event: &Event, cx| {
                    match event {
                        Event::Filter(chosen) => filter = *chosen,
                        Event::Open(thread) => selected = Some(thread.clone()),
                        Event::Move(spot) => {
                            println!("move to {spot:?}");
                            if let Some(spot) = spot {
                                panel.update(cx, |panel, cx| panel.set_spot(*spot, cx));
                            }
                        }
                        other => println!("{other:?}"),
                    }
                    let snapshot = fake.snapshot(filter, selected.clone());
                    panel.update(cx, |panel, cx| panel.set(snapshot, cx));
                })
                .detach();
                panel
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
