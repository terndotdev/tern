//! What an agent said, or the server of what the others did, as Markdown: a
//! few lines of it until the user asks for all.

use std::cell::Cell;

use gpui_kit::component::button::{Button, ButtonVariants as _};
use gpui_kit::component::text::{TextView, TextViewState};
use gpui_kit::component::{IconName, Sizable as _};
use gpui_kit::*;

use super::text::t;

/// `view` of words that came from the server. It only opens a link to the web:
/// a step names files of its server's machine, which its thread opens.
pub(super) fn words(view: TextView) -> TextView {
    view.selectable(true).link(|link, _| {
        let web = link.url.starts_with("https://") || link.url.starts_with("http://");
        web.then(|| link.clone())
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

    /// All of it, or `lines` lines.
    pub(super) fn text(&self, lines: usize) -> TextView {
        let view = words(TextView::new(&self.view));
        match self.whole {
            true => view,
            false => view.max_lines(lines),
        }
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
