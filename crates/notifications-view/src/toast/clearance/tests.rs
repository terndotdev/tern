use gpui_kit::base::Root;
use gpui_kit::prelude::*;
use gpui_kit::{
    Bounds, Context, Entity, Pixels, StyleRefinement, TestAppContext, VisualTestContext, Window,
    div, point, px, size,
};
use tern_notifications::mode::NotificationMode;
use tern_notifications::{About, Alert, AlertKind};
use tern_protocol::ids::ThreadId;

use super::{Place, keep_clear, place};
use crate::prefs::Prefs;
use crate::toast::ThreadToasts;

const CARD: Pixels = px(102.);

fn bar(left: f32, top: f32) -> Bounds<Pixels> {
    Bounds::new(point(px(left), px(top)), size(px(280.), px(36.)))
}

fn at(top: f32, limit: usize) -> Place {
    Place {
        top: px(top),
        width: px(360.),
        limit,
    }
}

#[test]
fn toasts_start_below_a_bar_in_their_way() {
    let window = size(px(1200.), px(800.));
    assert_eq!(place(window, CARD, &[]), at(68., 5));
    assert_eq!(place(window, CARD, &[bar(908., 64.)]), at(108., 5));
    // One under the other, in any order, as a side chat's below the header
    // of its panel.
    let bars = [bar(908., 110.), bar(700., 64.)];
    assert_eq!(place(window, CARD, &bars), at(154., 5));
}

#[test]
fn a_bar_beside_the_toasts_leaves_them_where_they_are() {
    // The conversation ends left of an open right panel.
    let window = size(px(1200.), px(800.));
    assert_eq!(place(window, CARD, &[bar(400., 64.)]), at(68., 5));
}

#[test]
fn toasts_stay_above_a_bar_further_down() {
    // A side chat docked at the bottom: the stack ends before its bar.
    let window = size(px(1200.), px(800.));
    assert_eq!(place(window, CARD, &[bar(908., 400.)]), at(68., 3));
}

#[test]
fn fewer_toasts_show_below_a_bar_in_a_short_window() {
    assert_eq!(place(size(px(600.), px(300.)), CARD, &[]), at(68., 2));
    let under = [bar(308., 64.)];
    assert_eq!(place(size(px(600.), px(300.)), CARD, &under), at(108., 1));
    // No room for one below the bar either: a toast still shows.
    assert_eq!(place(size(px(600.), px(180.)), CARD, &under), at(68., 1));
}

/// A conversation with a find bar where tern's is.
struct Conversation {
    find: bool,
}

impl Render for Conversation {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        div()
            .id("conversation")
            .size_full()
            .relative()
            .when(self.find, |this| {
                this.child(
                    div()
                        .debug_selector(|| "bar".into())
                        .absolute()
                        .top(px(64.))
                        .right(px(12.))
                        .w(px(280.))
                        .h(px(36.))
                        .child(keep_clear("clear", window, cx)),
                )
            })
    }
}

/// The window's content, which caches the conversation as tern's does.
struct Content {
    conversation: Entity<Conversation>,
}

impl Render for Content {
    fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
        div().size_full().child(
            self.conversation
                .clone()
                .cached(StyleRefinement::default().size_full()),
        )
    }
}

fn push(toasts: &Entity<ThreadToasts>, thread: &str, cx: &mut VisualTestContext) {
    let alert = Alert {
        about: About::Thread(ThreadId(thread.into())),
        kind: AlertKind::Approval,
        body: thread.into(),
    };
    toasts.update_in(cx, |toasts, window, cx| {
        toasts.push(thread.to_owned().into(), alert, window, cx)
    });
    cx.run_until_parked();
}

/// The newest toast is at the top of the stack.
fn top_of(toast: &'static str, cx: &mut VisualTestContext) -> Pixels {
    cx.debug_bounds(toast).unwrap().top()
}

#[gpui_kit::test]
fn toasts_stack_below_the_find_bar_until_it_closes(cx: &mut TestAppContext) {
    cx.update(|cx| {
        gpui_kit::component::init(cx);
        cx.set_global(Prefs {
            mode: NotificationMode::Off,
            in_app: true,
            save_mode: |_, _| {},
            save_in_app: |_, _| {},
        });
        crate::toast::install(|_, _| {}, cx);
    });
    let conversation = cx.new(|_| Conversation { find: false });
    let shown = conversation.clone();
    let (root, cx) = cx.add_window_view(|window, cx| {
        let content = cx.new(|_| Content {
            conversation: shown,
        });
        Root::new(content, window, cx)
    });
    let toasts = root.read_with(cx, |root, _| root.plugin::<ThreadToasts>().unwrap());
    let set_find = |find: bool, cx: &mut VisualTestContext| {
        conversation.update(cx, |conversation, cx| {
            conversation.find = find;
            cx.notify();
        });
        cx.run_until_parked();
    };

    push(&toasts, "first", cx);
    assert_eq!(top_of("toast-first", cx), px(68.));

    // Toasts already up move out of the way, and each new one draws the
    // window again while the conversation stays cached.
    set_find(true, cx);
    let bar = cx.debug_bounds("bar").unwrap();
    assert_eq!(top_of("toast-first", cx), bar.bottom() + super::GAP);
    for (thread, toast) in [("second", "toast-second"), ("third", "toast-third")] {
        push(&toasts, thread, cx);
        assert_eq!(top_of(toast, cx), bar.bottom() + super::GAP);
    }

    set_find(false, cx);
    assert_eq!(top_of("toast-third", cx), px(68.));
}
