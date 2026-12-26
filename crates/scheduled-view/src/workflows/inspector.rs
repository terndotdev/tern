//! What there is to know of an open run, workflow or coordinator beside its
//! flow: what it asks of the user, the step they picked, and the rest. Each is
//! behind a tab, and what needs the user shows first.
//!
//! It is in the app's right panel, which the user opens and puts away
//! ([`Panel`]), so the page has the flow alone under its heading and does not
//! scroll. Where there is no flow, it has the flow's place instead.

use std::cell::{Cell, RefCell};

use gpui_kit::component::scroll::ScrollableElement as _;
use gpui_kit::component::{ActiveTheme as _, h_flex, v_flex};
use gpui_kit::*;
use tern_scheduled::entries::EntryId;
use tern_scheduled::workflows::State;

use super::HEADER;
use super::run::WIDTH;
use super::stops::Stops;
use super::tabs::{self, Label};
use super::text::t;

/// What is open, as far as the app's right panel goes by it.
pub(super) struct Open {
    pub(super) item: Item,
    /// Whether it has a flow, and something beside that.
    pub(super) beside: bool,
    /// Whether the user is to see that by themselves: it asks for something, or
    /// says what went wrong.
    pub(super) calls: bool,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) enum Item {
    Entry(EntryId),
    /// A workflow of the library, by what a start names it by.
    Workflow(String),
}

/// Whether the app's right panel shows the inspector, whichever of the page's
/// lists what is open is from.
#[derive(Default)]
pub(super) struct Panel {
    item: RefCell<Option<Item>>,
    has: Cell<bool>,
    open: Cell<bool>,
    /// Whether the user put it away since what is open was opened.
    put_away: Cell<bool>,
}

impl Panel {
    /// Takes in what is open now. What calls for the user opens the panel,
    /// unless they put it away while the same was open.
    pub(super) fn follow(&self, open: Option<Open>) {
        let item = open.as_ref().map(|open| &open.item);
        if self.item.borrow().as_ref() != item {
            self.item.replace(item.cloned());
            self.put_away.set(false);
        }
        self.has.set(open.as_ref().is_some_and(|open| open.beside));
        if open.is_some_and(|open| open.calls) && !self.put_away.get() {
            self.open.set(true);
        }
    }

    /// Whether there is something to show in it.
    pub(super) fn has(&self) -> bool {
        self.has.get()
    }

    pub(super) fn shows(&self) -> bool {
        self.has.get() && self.open.get()
    }

    /// Opens it, or puts it away, as the user says.
    pub(super) fn set(&self, open: bool) {
        self.open.set(open);
        self.put_away.set(!open);
    }
}

/// What the inspector shows one at a time.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum Part {
    /// What the user is to look at or to decide.
    Asks,
    /// The step that is picked in the flow.
    Step,
    /// What else there is to know.
    Overview,
}

/// How much there is in [`Part::Asks`].
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub(super) struct Asks {
    /// What waits for the user.
    pub(super) open: usize,
    /// What did while it was on screen, and says how it ended.
    pub(super) closed: usize,
}

/// Which part shows, and how far each is scrolled.
#[derive(Default)]
pub(super) struct Inspector {
    /// The one the user went to. While there is none, it is the one that
    /// matters most.
    chosen: Option<Part>,
    asks: Asks,
    /// Whether there are steps to pick.
    steps: bool,
    step: Option<String>,
    scrolls: [ScrollHandle; 3],
}

impl Inspector {
    /// Shows what matters most, from its top, as when the user comes to it.
    pub(super) fn open(&mut self) {
        self.chosen = None;
        for scroll in &self.scrolls {
            scroll.set_offset(Point::default());
        }
    }

    /// Goes to `part`, as the user asked.
    pub(super) fn show(&mut self, part: Part) {
        self.chosen = Some(part);
    }

    /// Takes in what there is now: what is asked, whether there are `steps` to
    /// pick, and the one that is picked. Nothing that comes takes the user from
    /// the part they went to.
    pub(super) fn follow(&mut self, asks: Asks, steps: bool, step: Option<&str>) {
        if self.step.as_deref() != step {
            self.scrolls[Part::Step as usize].set_offset(Point::default());
        }
        (self.asks, self.steps) = (asks, steps);
        // Letting go of a step leaves nothing to say of it.
        let let_go = self.step.is_some() && step.is_none();
        self.chosen = self
            .chosen
            .filter(|part| self.has(*part) && !(let_go && *part == Part::Step));
        self.step = step.map(str::to_owned);
    }

    /// Shows what there is to say of `step`, whose card was pressed, in the
    /// `panel`, and has the step to pick: none where that shows already. A press
    /// beside the cards has no step, and puts the panel away.
    pub(super) fn press(&mut self, step: Option<String>, panel: &Panel) -> Option<String> {
        let Some(step) = step else {
            // Away already, it still opens for what comes to ask something.
            if panel.shows() {
                panel.set(false);
            }
            return None;
        };
        let shows = self.part() == Part::Step && self.step.as_ref() == Some(&step);
        let shows = shows && panel.shows();
        self.show(Part::Step);
        panel.set(true);
        (!shows).then_some(step)
    }

    fn has(&self, part: Part) -> bool {
        match part {
            Part::Asks => self.asks.open + self.asks.closed > 0,
            Part::Step => self.steps,
            Part::Overview => true,
        }
    }

    pub(super) fn part(&self) -> Part {
        self.chosen.unwrap_or(match self.step {
            _ if self.has(Part::Asks) => Part::Asks,
            Some(_) if self.has(Part::Step) => Part::Step,
            _ => Part::Overview,
        })
    }

    /// Where the part that shows is scrolled.
    pub(super) fn scroll(&self) -> &ScrollHandle {
        &self.scrolls[self.part() as usize]
    }

    /// The tabs of its parts, of which the user goes to one with `choose`. They
    /// are one of the `stops`.
    pub(super) fn tabs(
        &self,
        stops: &Stops,
        choose: impl Fn(Part, &mut Window, &mut App) + Clone + 'static,
        cx: &App,
    ) -> Div {
        let text = t(cx);
        let asks = match self.asks.open {
            0 => text.decision,
            _ => (text.state)(State::NeedsYou),
        };
        let parts = [
            (Part::Asks, asks, self.asks.open, "workflow-part-asks"),
            (Part::Step, text.picked_step, 0, "workflow-part-step"),
            (Part::Overview, text.overview, 0, "workflow-part-overview"),
        ];
        let parts = parts.into_iter().filter(|(part, ..)| self.has(*part));
        let tabs = tabs::tabs(
            "workflow-parts",
            text.parts,
            parts.map(|(part, text, waits, selector)| {
                (part, Label { text, waits }, selector.to_owned())
            }),
            self.part(),
            false,
            choose,
            cx,
        );
        stops.group("workflow-parts", tabs, cx)
    }

    /// The part that shows, with `content` in it under its `head`, which stays
    /// and is as high as the page's header beside it.
    pub(super) fn render(
        &self,
        head: Option<Div>,
        content: Vec<AnyElement>,
        cx: &App,
    ) -> AnyElement {
        let scroll = self.scroll();
        let head = head.map(|head| {
            h_flex()
                .flex_none()
                .h(px(HEADER))
                .px_3()
                .border_b_1()
                .border_color(cx.theme().border)
                .child(head)
        });
        let part = div()
            .id(("workflow-part", self.part() as usize))
            .debug_selector(|| "workflow-part".into())
            .size_full()
            .overflow_y_scroll()
            .track_scroll(scroll)
            .px_4()
            .pt_3()
            .pb_5()
            .child(v_flex().w_full().max_w(px(WIDTH)).children(content));
        v_flex()
            .debug_selector(|| "workflow-inspector".into())
            .size_full()
            .children(head)
            .child(
                div()
                    .relative()
                    .flex_1()
                    .min_h_0()
                    .w_full()
                    .child(part)
                    .vertical_scrollbar(scroll),
            )
            .into_any_element()
    }
}

/// `body` in all the room under `heading`, which stays.
pub(super) fn under(heading: Option<impl IntoElement>, body: impl IntoElement) -> Div {
    v_flex()
        .size_full()
        .children(heading)
        .child(div().flex_1().min_h_0().w_full().child(body))
}

#[cfg(test)]
mod tests {
    use super::{Asks, Inspector, Part};

    const NOTHING: Asks = Asks { open: 0, closed: 0 };
    const ASKED: Asks = Asks { open: 1, closed: 0 };
    const DECIDED: Asks = Asks { open: 0, closed: 1 };

    #[test]
    fn what_needs_the_user_shows_first() {
        let mut inspector = Inspector::default();
        inspector.follow(NOTHING, true, None);
        assert_eq!(inspector.part(), Part::Overview);
        inspector.follow(NOTHING, true, Some("fix"));
        assert_eq!(inspector.part(), Part::Step);
        inspector.follow(ASKED, true, Some("fix"));
        assert_eq!(inspector.part(), Part::Asks);
        // How it was decided stays.
        inspector.follow(DECIDED, true, Some("fix"));
        assert_eq!(inspector.part(), Part::Asks);
        inspector.follow(NOTHING, true, Some("fix"));
        assert_eq!(inspector.part(), Part::Step);
        // There is nothing to say of a step before the steps came.
        inspector.follow(NOTHING, false, Some("fix"));
        assert_eq!(inspector.part(), Part::Overview);
    }

    #[test]
    fn nothing_that_comes_takes_the_user_from_where_they_went() {
        for part in [Part::Step, Part::Overview] {
            let mut inspector = Inspector::default();
            inspector.follow(NOTHING, true, Some("fix"));
            inspector.show(part);
            inspector.follow(ASKED, true, Some("fix"));
            assert_eq!(inspector.part(), part);
            // The page goes to it for the next one that opens.
            inspector.open();
            assert_eq!(inspector.part(), Part::Asks);
        }
        // From a part that goes, it does.
        let mut inspector = Inspector::default();
        inspector.follow(ASKED, true, None);
        inspector.show(Part::Asks);
        inspector.follow(NOTHING, true, None);
        assert_eq!(inspector.part(), Part::Overview);
    }
}
