//! The parsed code of the blocks on screen, and of the last ones that left it.
//!
//! A text view keeps its text parsed, colored and laid out for as long as its
//! state lasts, and a state made as its block is drawn goes once the block is
//! out of sight. A block that came back into sight was then read and colored
//! anew, and each of its lines shaped again, a piece for each color. That was
//! most of the slowest frames of a scroll through answers with code (#1737).

use std::cell::{Cell, RefCell};
use std::collections::VecDeque;
use std::rc::Rc;

use gpui_kit::component::text::TextViewState;
use gpui_kit::*;

use crate::long_text::LongText;

#[cfg(test)]
pub(super) mod tests;

/// How much code the blocks out of sight may hold in all windows together, in
/// bytes: some 1,500 lines. What a text view keeps of a letter takes 32 bytes
/// for its shape, and what it keeps of a piece in one color some 400 more, so
/// this comes to about 7 MB.
const UNSEEN: usize = 64 << 10;

/// What a block takes besides its code, in bytes of code. It has short ones let
/// go too.
const BLOCK: usize = 512;

/// A block's code as its text view has it.
#[derive(Clone)]
pub(super) struct Kept {
    /// The window and the id the block has in it.
    place: (WindowId, SharedString),
    /// The code as Markdown.
    source: SharedString,
    pub(super) state: Entity<TextViewState>,
    pub(super) code: LongText,
    pub(super) laid_out: Rc<Cell<LaidOut>>,
}

impl Kept {
    /// How much of [`UNSEEN`] it takes.
    fn takes(&self) -> usize {
        self.source.len() + BLOCK
    }

    /// Whether the text view has read all of the code. It reads a long one
    /// beside the window, and has nothing of it, or what it was before, until
    /// then.
    pub(super) fn is_read(&self, cx: &App) -> bool {
        let read = self.state.read(cx).rendered_text();
        read.as_str().trim_end() == self.code.as_str().trim_end()
    }
}

/// What is known of how the text view of a block lays its code out.
#[derive(Default, Clone, Copy)]
pub(super) struct LaidOut {
    /// How wide it was the last time.
    pub(super) width: Option<Pixels>,
    /// Whether it was not as tall then as the plain code is.
    pub(super) uneven: bool,
}

impl LaidOut {
    fn unknown() -> Rc<Cell<Self>> {
        let laid_out = Rc::default();
        #[cfg(test)]
        tests::ALL.with_borrow_mut(|all| all.push(Rc::downgrade(&laid_out)));
        laid_out
    }
}

/// The blocks nothing draws, the one that was drawn last at the end. Shared, and
/// not written as a global is, since a view that draws one would then count as
/// changed whenever another came or went.
#[derive(Default, Clone)]
struct Unseen(Rc<RefCell<VecDeque<Kept>>>);

impl Global for Unseen {}

/// The state of a block that is drawn, which lasts while it is.
struct Shown(Kept);

/// The code `code` of the block `id`, whose Markdown is `source`: what the block
/// was drawn from before, unless that was too long ago.
pub(super) fn kept(
    id: &SharedString,
    code: &SharedString,
    source: SharedString,
    window: &mut Window,
    cx: &mut App,
) -> Kept {
    let key = SharedString::from(format!("{id}-kept"));
    let shown = window.use_keyed_state(key, cx, |window, cx| {
        let unseen = Unseen::of(cx);
        let place = (window.window_handle().window_id(), id.clone());
        let kept = unseen.take(&place).unwrap_or_else(|| Kept {
            place,
            state: cx.new(|cx| TextViewState::markdown(&source, cx)),
            source: source.clone(),
            code: LongText::new(code.clone()),
            laid_out: LaidOut::unknown(),
        });
        cx.on_release(move |shown: &mut Shown, _| unseen.keep(shown.0.clone()))
            .detach();
        Shown(kept)
    });
    let mut kept = shown.read(cx).0.clone();
    if kept.source != source {
        (kept.state).update(cx, |state, cx| state.set_text(&source, cx));
        kept.source = source;
        kept.code = LongText::new(code.clone());
        kept.laid_out = LaidOut::unknown();
        shown.update(cx, |shown, _| shown.0 = kept.clone());
    }
    kept
}

impl Unseen {
    fn of(cx: &mut App) -> Self {
        if !cx.has_global::<Self>() {
            cx.set_global(Self::default());
        }
        cx.global::<Self>().clone()
    }

    fn take(&self, place: &(WindowId, SharedString)) -> Option<Kept> {
        let mut blocks = self.0.borrow_mut();
        let at = blocks.iter().rposition(|kept| kept.place == *place)?;
        blocks.remove(at)
    }

    /// Takes `kept` in and lets go of the oldest that are too many with it. One
    /// that would take the room of all others is not kept.
    fn keep(&self, kept: Kept) {
        if kept.takes() > UNSEEN {
            return;
        }
        let mut blocks = self.0.borrow_mut();
        blocks.push_back(kept);
        let mut taken: usize = blocks.iter().map(Kept::takes).sum();
        let mut gone = Vec::new();
        while taken > UNSEEN
            && let Some(oldest) = blocks.pop_front()
        {
            taken -= oldest.takes();
            gone.push(oldest);
        }
        // What goes with them may ask for a block itself.
        drop(blocks);
    }
}
