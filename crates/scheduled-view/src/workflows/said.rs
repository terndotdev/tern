//! What an agent said, or the server of what the others did, as Markdown: a
//! few lines of it until the user asks for all.

use std::cell::Cell;
use std::sync::Arc;

use gpui_kit::component::button::{Button, ButtonVariants as _};
use gpui_kit::component::text::{TextView, TextViewState};
use gpui_kit::component::{ActiveTheme as _, IconName, Sizable as _};
use gpui_kit::*;
use tern_scheduled::workflows::names::Worded;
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
    view.selectable(true).link(code_block::web_link)
}

/// `view` with its code in the conversation's blocks, whose buttons are stops
/// of the page that `decisions` are on. Code that is `cut` short has none. One
/// that starts where `markdown` says can show as it reads. No other view on
/// screen is named `document`.
pub(super) fn coded(
    view: TextView,
    document: SharedString,
    markdown: Arc<[usize]>,
    cut: bool,
    decisions: WeakEntity<Decisions>,
) -> TextView {
    view.markdown_block_parser(code_block::parse)
        .markdown_block_renderer(code_block::NAME, move |node, window, cx| {
            let start = code_block::start(node);
            let extras = Extras {
                markdown: markdown.contains(&start),
                bare: cut,
                ..Extras::default()
            };
            let block = code_block::render(&document, node, extras, window, cx);
            let decisions = decisions.upgrade().filter(|_| !cut);
            let Some(decisions) = decisions else {
                return block;
            };
            let id = format!("{document}-code-{start}");
            let block = decisions.read(cx).stops.group(id, block, cx);
            block.into_any_element()
        })
}

pub(super) struct Said {
    source: String,
    /// Where the code in it starts that is Markdown itself.
    markdown: Arc<[usize]>,
    view: Entity<TextViewState>,
    /// Whether the user asked for all of it.
    whole: bool,
    /// Whether it was last drawn with the button for the rest of it.
    folds: Cell<bool>,
    _clamped: Subscription,
}

impl Said {
    /// What was `said` in place of what was `before`, as much of it as the user
    /// had asked for.
    pub(super) fn new<V: 'static>(
        said: Worded<'_>,
        before: Option<&Self>,
        cx: &mut Context<V>,
    ) -> Self {
        let source = said.text.into_owned();
        let view = cx.new(|cx| TextViewState::markdown(&source, cx));
        // Whether it all fits is known once it is drawn.
        let clamped = cx.observe(&view, |_, _, cx| cx.notify());
        Self {
            source,
            markdown: said.markdown.into(),
            view,
            whole: before.is_some_and(|before| before.whole),
            folds: Cell::default(),
            _clamped: clamped,
        }
    }

    pub(super) fn source(&self) -> &str {
        &self.source
    }

    /// What its code blocks are of.
    fn document(&self) -> SharedString {
        format!("workflow-said-{}", self.view.entity_id()).into()
    }

    /// Shows all of it, or a few lines again, whose code is as it was written:
    /// they have no button that says otherwise.
    pub(super) fn toggle(&mut self, cx: &mut App) {
        self.whole = !self.whole;
        if !self.whole {
            code_block::show_sources(&self.document(), cx);
        }
    }

    /// Whether there is more of it than `lines` show, or the user asked for all.
    fn folds(&self, cx: &App) -> bool {
        self.whole || (!self.is_previewed(cx) && self.view.read(cx).is_clamped())
    }

    /// Whether some of its code shows as it reads. That can be longer than its
    /// source, and all of it shows then, or the button that goes back would go
    /// under the pointer.
    pub(super) fn is_previewed(&self, cx: &App) -> bool {
        code_block::is_previewed(&self.document(), cx)
    }

    /// Whether it was last drawn with its button if it needs one, which shows
    /// once it is laid out.
    pub(super) fn is_settled(&self, cx: &App) -> bool {
        self.folds.get() == self.folds(cx)
    }

    /// All of it, or `lines` lines, on the page that `decisions` are on.
    pub(super) fn text(&self, lines: usize, decisions: WeakEntity<Decisions>, cx: &App) -> Div {
        let cut = !self.whole && self.folds(cx);
        let view = words(TextView::new(&self.view));
        let view = coded(view, self.document(), self.markdown.clone(), cut, decisions);
        let view = match self.whole || self.is_previewed(cx) {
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
