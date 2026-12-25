//! What an agent said, or the server of what the others did, as Markdown: a
//! few lines of it until the user asks for all.

use std::cell::Cell;

use gpui_kit::component::button::{Button, ButtonVariants as _};
use gpui_kit::component::text::{TextView, TextViewState};
use gpui_kit::component::{ActiveTheme as _, IconName, Sizable as _};
use gpui_kit::*;
use tern_ui::code_block::{self, Extras};
use tern_ui::look;

use super::question::Decisions;
use super::text::t;

/// How much of the foot fades out when there is more: a line, since one of code
/// may be cut in the middle of its letters.
const FADE: Rems = rems(1.25);

/// `view` of words that came from the server. It only opens a link to the web:
/// a step names files of its server's machine, which its thread opens.
pub(super) fn words(view: TextView) -> TextView {
    view.selectable(true).link(|link, _| {
        let web = link.url.starts_with("https://") || link.url.starts_with("http://");
        web.then(|| link.clone())
    })
}

/// `view` with its code in the conversation's blocks, whose buttons are stops
/// of the page that `decisions` are on. Code that is `cut` short has none. No
/// other view on screen is named `document`.
pub(super) fn coded(
    view: TextView,
    document: SharedString,
    cut: bool,
    decisions: WeakEntity<Decisions>,
) -> TextView {
    view.markdown_block_parser(code_block::parse)
        .markdown_block_renderer(code_block::NAME, move |node, window, cx| {
            let extras = Extras {
                cut,
                ..Extras::default()
            };
            let block = code_block::render(&document, node, extras, window, cx);
            let decisions = decisions.upgrade().filter(|_| !cut);
            let Some(decisions) = decisions else {
                return block;
            };
            let id = format!("{document}-code-{}", code_block::start(node));
            let block = decisions.read(cx).stops.group(id, block, cx);
            block.into_any_element()
        })
}

pub(super) struct Said {
    source: String,
    view: Entity<TextViewState>,
    /// Whether the user asked for all of it.
    whole: bool,
    /// Whether it was last drawn with the button for the rest of it.
    folds: Cell<bool>,
    _clamped: Subscription,
}

impl Said {
    /// `source` in place of what was said `before`, as much of it as the user
    /// had asked for.
    pub(super) fn new<V: 'static>(
        source: String,
        before: Option<&Self>,
        cx: &mut Context<V>,
    ) -> Self {
        let view = cx.new(|cx| TextViewState::markdown(&source, cx));
        // Whether it all fits is known once it is drawn.
        let clamped = cx.observe(&view, |_, _, cx| cx.notify());
        Self {
            source,
            view,
            whole: before.is_some_and(|before| before.whole),
            folds: Cell::default(),
            _clamped: clamped,
        }
    }

    pub(super) fn source(&self) -> &str {
        &self.source
    }

    /// Shows all of it, or a few lines again.
    pub(super) fn toggle(&mut self) {
        self.whole = !self.whole;
    }

    /// Whether there is more of it than `lines` show, or the user asked for all.
    fn folds(&self, cx: &App) -> bool {
        self.whole || self.view.read(cx).is_clamped()
    }

    /// Whether it was last drawn with its button if it needs one, which shows
    /// once it is laid out.
    pub(super) fn is_settled(&self, cx: &App) -> bool {
        self.folds.get() == self.folds(cx)
    }

    /// All of it, or `lines` lines, on the page that `decisions` are on.
    pub(super) fn text(&self, lines: usize, decisions: WeakEntity<Decisions>, cx: &App) -> Div {
        let document = format!("workflow-said-{}", self.view.entity_id());
        let cut = !self.whole && self.folds(cx);
        let view = words(TextView::new(&self.view));
        let view = coded(view, document.into(), cut, decisions);
        let view = match self.whole {
            true => view,
            false => view.max_lines(lines),
        };
        let fade = cut.then(|| look::foot_fade(cx.theme().background).h(FADE));
        div().relative().child(view).children(fade)
    }

    /// The button that shows all of what `step` came to, or less of it. `None`
    /// when all of it shows anyway.
    pub(super) fn fold(&self, id: impl Into<ElementId>, step: &str, cx: &App) -> Option<Button> {
        let folds = self.folds(cx);
        self.folds.set(folds);
        let text = t(cx);
        let (label, icon, of) = match self.whole {
            true => (text.show_less, IconName::ChevronUp, text.show_less_of),
            false => (text.show_all, IconName::ChevronDown, text.show_all_of),
        };
        folds.then(|| {
            Button::new(id)
                .ghost()
                .xsmall()
                .icon(icon)
                .label(label)
                .accessibility_label(of(step))
        })
    }
}
