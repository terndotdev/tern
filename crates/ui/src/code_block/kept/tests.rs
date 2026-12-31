use std::cell::{Cell, RefCell};
use std::rc::{Rc, Weak};

use gpui_kit::component::text::TextViewState;
use gpui_kit::{
    Context, Entity, EntityId, IntoElement, Render, SharedString, TestAppContext, WeakEntity,
    Window, WindowHandle, div,
};

use super::{BLOCK, LaidOut, UNSEEN, kept};

thread_local! {
    /// How each block that is still kept was laid out, for the tests of what lays
    /// them out.
    pub(super) static ALL: RefCell<Vec<Weak<Cell<LaidOut>>>> = const { RefCell::new(Vec::new()) };
}

/// How the blocks this test's thread keeps were laid out the last time.
pub(in crate::code_block) fn laid_out() -> Vec<LaidOut> {
    ALL.with_borrow(|all| {
        all.iter()
            .filter_map(|one| Some(one.upgrade()?.get()))
            .collect()
    })
}

/// Draws some of its blocks, whose code is as long as it says.
struct Blocks {
    code: usize,
    shown: Vec<usize>,
    /// What each block shown was last drawn from.
    states: Rc<RefCell<Vec<Entity<TextViewState>>>>,
}

impl Render for Blocks {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let states = (self.shown.iter()).map(|block| {
            let id = SharedString::from(format!("block-{block}"));
            let source = SharedString::from("x".repeat(self.code));
            kept(&id, &"x".into(), source, window, cx).state
        });
        let states = states.collect();
        self.states.replace(states);
        div()
    }
}

fn blocks(code: usize, cx: &mut TestAppContext) -> WindowHandle<Blocks> {
    cx.add_window(|_, _| Blocks {
        code,
        shown: Vec::new(),
        states: Rc::default(),
    })
}

/// Draws these blocks and gives what each is drawn from.
fn show(
    window: WindowHandle<Blocks>,
    shown: impl IntoIterator<Item = usize>,
    cx: &mut TestAppContext,
) -> Vec<WeakEntity<TextViewState>> {
    let shown = shown.into_iter().collect();
    window
        .update(cx, |blocks, _, cx| {
            blocks.shown = shown;
            cx.notify();
        })
        .unwrap();
    cx.run_until_parked();
    // What the frame let go of goes with the next update.
    cx.update(|_| {});
    let states = window.update(cx, |blocks, _, _| blocks.states.take());
    states.unwrap().iter().map(Entity::downgrade).collect()
}

fn ids(states: &[WeakEntity<TextViewState>]) -> Vec<EntityId> {
    states.iter().map(|state| state.entity_id()).collect()
}

/// How many blocks there is room for out of sight, each with this much code.
const ROOM: usize = 4;
const CODE: usize = UNSEEN / ROOM - BLOCK;

#[gpui_kit::test]
fn a_block_that_comes_back_is_drawn_from_what_it_was(cx: &mut TestAppContext) {
    cx.update(gpui_kit::init);
    let window = blocks(CODE, cx);
    let first = show(window, [0, 1], cx);
    show(window, [], cx);
    assert_eq!(
        ids(&show(window, [1, 0], cx)),
        [1, 0].map(|at| first[at].entity_id())
    );
    // Another window has its own, which draws nothing of what is selected here.
    let other = blocks(CODE, cx);
    show(window, [], cx);
    assert_ne!(ids(&show(other, [0], cx)), [first[0].entity_id()]);
}

#[gpui_kit::test]
fn past_the_limit_the_code_out_of_sight_the_longest_goes(cx: &mut TestAppContext) {
    cx.update(gpui_kit::init);
    let window = blocks(CODE, cx);
    let states: Vec<_> = (0..ROOM + 2)
        .flat_map(|block| show(window, [block], cx))
        .collect();
    let left = |cx: &mut TestAppContext| -> Vec<usize> {
        cx.run_until_parked();
        (0..states.len())
            .filter(|at| states[*at].upgrade().is_some())
            .collect()
    };
    // The one in sight takes none of the room.
    assert_eq!(left(cx), [1, 2, 3, 4, 5]);
    show(window, [], cx);
    assert_eq!(left(cx), [2, 3, 4, 5]);
    // Seen again, one is the last to go.
    show(window, [2], cx);
    show(window, [6], cx);
    show(window, [], cx);
    assert_eq!(left(cx), [2, 4, 5]);
}

#[gpui_kit::test]
fn a_block_too_long_to_keep_lets_the_others_stay(cx: &mut TestAppContext) {
    cx.update(gpui_kit::init);
    let window = blocks(CODE, cx);
    let states = show(window, [0, 1], cx);
    let long = window
        .update(cx, |blocks, _, _| blocks.code = UNSEEN)
        .map(|()| show(window, [2], cx));
    show(window, [], cx);
    cx.run_until_parked();
    assert!(long.unwrap()[0].upgrade().is_none());
    assert!(states.iter().all(|state| state.upgrade().is_some()));
}

#[gpui_kit::test]
fn a_block_whose_code_changed_out_of_sight_shows_the_new_one(cx: &mut TestAppContext) {
    cx.update(gpui_kit::init);
    let window = blocks(3, cx);
    let states = show(window, [0], cx);
    show(window, [], cx);
    window.update(cx, |blocks, _, _| blocks.code = 5).unwrap();
    let again = show(window, [0], cx);
    assert_eq!(ids(&again), ids(&states));
    let text = states[0].upgrade().unwrap();
    let text = text.read_with(cx, |state, _| state.rendered_text().as_str().to_owned());
    assert_eq!(text.trim_end(), "xxxxx");
}
