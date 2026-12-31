use std::time::Duration;

use gpui_kit::test::TestWindowExt as _;
use gpui_kit::{
    Context, Empty, Entity, IntoElement, ParentElement as _, Pixels, Point, Render, Styled as _,
    TestAppContext, VisualTestContext, Window, div, point, px,
};
use jiff::Timestamp;
use tern_protocol::thread::Subagent;
use tern_thread_panel::agents::{AgentGroups, Fold, SubagentsFold};
use tern_thread_panel::card::CARD_WIDTH;
use tern_thread_panel::testing;
use tern_ui::Sends;
use tern_ui::look::THREAD_PANEL_ROW_HEIGHT;

use super::{Agents, Asks, RESULT_LINES, ShowSubagent, StopSubagent, section};

/// The agents section alone, at the panel's width, with one subagent under
/// the row that counts them.
struct Section {
    subagent: Subagent,
    fold: SubagentsFold,
    asks: Asks,
    /// What the section asked.
    asked: Vec<String>,
}

impl Section {
    fn new(subagent: Subagent, window: &Window, cx: &Context<Self>) -> Self {
        Self {
            subagent,
            fold: SubagentsFold::default(),
            asks: Asks::new(
                notes(|fold: Fold| format!("{fold:?}"), window, cx),
                notes(
                    |ShowSubagent(child)| format!("show {}", child.0),
                    window,
                    cx,
                ),
                notes(|StopSubagent(_)| "stop".into(), window, cx),
            ),
            asked: Vec::new(),
        }
    }
}

fn notes<T: 'static>(say: fn(T) -> String, window: &Window, cx: &Context<Section>) -> Sends<T> {
    let window = window.window_handle();
    Sends::new(cx.weak_entity(), window, say, |section, said, _, _| {
        section.asked.push(said);
    })
}

impl Render for Section {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let agents = Agents {
            groups: AgentGroups::collect(
                &testing::parent(),
                std::slice::from_ref(&self.subagent),
                &[],
            ),
            handoffs: Vec::new(),
            providers: &[],
            fold: &self.fold,
            mark: |_, _, _| Empty.into_any_element(),
        };
        let body = section(agents, &self.asks, false, cx).map(|(body, _)| body);
        // At the window's right edge, as the panel is, so the card has room
        // on its left.
        div()
            .size_full()
            .flex()
            .justify_end()
            .child(div().w(px(CARD_WIDTH)).children(body))
    }
}

/// How tall `result` is in the hover card of the section's subagent.
fn result_height(
    section: &Entity<Section>,
    result: impl Into<String>,
    cx: &mut VisualTestContext,
) -> f32 {
    section.update(cx, |section, cx| {
        section.subagent.result = Some(result.into());
        cx.notify();
    });
    cx.run_until_parked();
    cx.update(|window, cx| window.draw(cx).clear(cx));
    let bounds = cx
        .debug_bounds("subagent-result")
        .expect("the hover card shows the result");
    f32::from(bounds.size.height)
}

/// A window on the section with a subagent at work, which keeps the group open.
fn open_section(cx: &mut TestAppContext) -> (Entity<Section>, &mut VisualTestContext) {
    cx.update(|cx| {
        gpui_kit::component::init(cx);
        cx.set_global(tern_ui::text::SystemLocale(tern_l10n::Locale::English));
        cx.set_global(tern_ui::text::ChosenLocale(None));
    });
    let subagent = testing::subagents(Timestamp::now())
        .expect("the fake subagents are well formed")
        .swap_remove(0);
    let (section, cx) = cx.add_window_view(|window, cx| {
        tern_ui::theme::install(cx);
        Section::new(subagent, window, cx)
    });
    cx.update(|window, _| window.activate_window());
    cx.run_until_parked();
    (section, cx)
}

/// The middle of the `n`th row of the section.
fn row(n: usize, cx: &mut VisualTestContext) -> Point<Pixels> {
    let width = cx.update(|window, _| window.viewport_size().width);
    point(
        width - px(CARD_WIDTH / 2.),
        px(THREAD_PANEL_ROW_HEIGHT * (n as f32 + 0.5)),
    )
}

#[gpui_kit::test]
fn a_click_asks_for_what_it_is_on_alone(cx: &mut TestAppContext) {
    let (section, cx) = open_section(cx);
    let child = section.read_with(cx, |section, _| {
        let child = section.subagent.child_thread_id.clone();
        child.expect("the subagent has its thread")
    });
    for at in [row(0, cx), row(1, cx)] {
        cx.simulate_click(at, Default::default());
    }
    cx.update(|window, cx| {
        window.draw(cx).clear(cx);
        window.click("stop-subagent", cx);
    });
    cx.run_until_parked();
    section.read_with(cx, |section, _| {
        let show = format!("show {}", child.0);
        assert_eq!(section.asked, ["Toggle { working: true }", &show, "stop"]);
    });
}

/// The card grew past its six lines for a result of several paragraphs, and
/// for one of six lines that ended in a line break. GPUI counts line breaks
/// toward a line clamp only for a text with an overflow, which is also what
/// ends a longer text in "…".
#[gpui_kit::test]
fn a_result_takes_at_most_six_lines_of_its_hover_card(cx: &mut TestAppContext) {
    let (section, cx) = open_section(cx);
    // The subagent's row is under the one that counts them.
    let row = row(1, cx);
    cx.simulate_mouse_move(row, None, Default::default());
    cx.executor().advance_clock(Duration::from_secs(1));

    let line = result_height(&section, "Done.", cx);
    let lines = |count: usize| vec!["Done."; count].join("\n");
    let six = line * RESULT_LINES as f32;
    assert_eq!(result_height(&section, lines(3), cx), line * 3.);
    assert_eq!(result_height(&section, lines(6), cx), six);
    assert_eq!(result_height(&section, lines(6) + "\n", cx), six);
    assert_eq!(result_height(&section, lines(7), cx), six);
    assert_eq!(result_height(&section, lines(40), cx), six);
    assert_eq!(result_height(&section, "Read a file. ".repeat(90), cx), six);
    assert_eq!(
        result_height(&section, "crates/example/src/".repeat(60), cx),
        six
    );
}
