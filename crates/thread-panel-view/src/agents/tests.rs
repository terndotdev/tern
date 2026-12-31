use std::time::Duration;

use gpui_kit::{
    AnyElement, App, Context, Empty, Entity, IntoElement, ParentElement as _, Render, Styled as _,
    TestAppContext, VisualTestContext, Window, div, point, px,
};
use jiff::Timestamp;
use tern_protocol::command::Command;
use tern_protocol::ids::ThreadId;
use tern_protocol::thread::Subagent;
use tern_thread_panel::agents::{AgentGroups, SubagentsFold};
use tern_thread_panel::card::CARD_WIDTH;
use tern_thread_panel::testing;
use tern_ui::look::THREAD_PANEL_ROW_HEIGHT;

use super::{Agents, Host, RESULT_LINES, section};

/// The agents section alone, at the panel's width, with one subagent under
/// the row that counts them.
struct Section {
    subagent: Subagent,
    fold: SubagentsFold,
}

impl Host for Section {
    fn provider_mark(_: Option<&str>, _: f32, _: &App) -> AnyElement {
        Empty.into_any_element()
    }

    fn subagents_fold(&mut self) -> &mut SubagentsFold {
        &mut self.fold
    }

    fn show_subagent(&mut self, _: ThreadId, _: &mut Window, _: &mut Context<Self>) {}

    fn stop_subagent(&mut self, _: Command, _: &mut Context<Self>) {}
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
        };
        let body = section(agents, false, cx).map(|(body, _)| body);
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

/// The card grew past its six lines for a result of several paragraphs, and
/// for one of six lines that ended in a line break. GPUI counts line breaks
/// toward a line clamp only for a text with an overflow, which is also what
/// ends a longer text in "…".
#[gpui_kit::test]
fn a_result_takes_at_most_six_lines_of_its_hover_card(cx: &mut TestAppContext) {
    cx.update(|cx| {
        gpui_kit::component::init(cx);
        cx.set_global(tern_ui::text::SystemLocale(tern_l10n::Locale::English));
        cx.set_global(tern_ui::text::ChosenLocale(None));
    });
    // One at work, which keeps the group open.
    let subagent = testing::subagents(Timestamp::now())
        .expect("the fake subagents are well formed")
        .swap_remove(0);
    let (section, cx) = cx.add_window_view(|_, cx| {
        tern_ui::theme::install(cx);
        Section {
            subagent,
            fold: SubagentsFold::default(),
        }
    });
    cx.update(|window, _| window.activate_window());
    cx.run_until_parked();

    let width = cx.update(|window, _| window.viewport_size().width);
    // The middle of the subagent's row, under the row that counts them.
    let row = point(
        width - px(CARD_WIDTH / 2.),
        px(THREAD_PANEL_ROW_HEIGHT * 1.5),
    );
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
