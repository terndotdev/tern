use gpui_kit::component::button::Button;
use gpui_kit::component::input::{Input, InputState};
use gpui_kit::component::{Root, v_flex};
use gpui_kit::{
    AppContext as _, Context, Entity, FocusHandle, Focusable as _, InteractiveElement as _,
    IntoElement, ParentElement as _, Render, TestAppContext, Window,
};

use super::{PanelFlags, PanelHover, heading_summary};
use crate::thread_sections::Section;

struct Inputs {
    hover: PanelHover,
    inside: Entity<InputState>,
    outside: Entity<InputState>,
    button: FocusHandle,
}

impl Inputs {
    fn new(window: &mut Window, cx: &mut Context<Self>) -> Self {
        Self {
            hover: PanelHover::new(cx),
            inside: cx.new(|cx| InputState::new(window, cx)),
            outside: cx.new(|cx| InputState::new(window, cx)),
            button: cx.focus_handle(),
        }
    }
}

impl Render for Inputs {
    fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
        v_flex().child(Input::new(&self.outside)).child(
            v_flex()
                .track_focus(&self.hover.focus)
                .child(Input::new(&self.inside))
                .child(Button::new("button").track_focus(&self.button)),
        )
    }
}

#[gpui_kit::test]
fn only_an_input_inside_the_panel_guards_dismissal(cx: &mut TestAppContext) {
    cx.update(gpui_kit::component::init);
    let mut inputs = None;
    let (_, cx) = cx.add_window_view(|window, cx| {
        let view = cx.new(|cx| Inputs::new(window, cx));
        inputs = Some(view.clone());
        Root::new(view, window, cx)
    });
    let inputs = inputs.unwrap();
    let (inside, outside, button) = inputs.read_with(cx, |this, cx| {
        (
            this.inside.focus_handle(cx),
            this.outside.focus_handle(cx),
            this.button.clone(),
        )
    });
    for (focus, guarded) in [(inside, true), (outside, false), (button, false)] {
        cx.update(|window, cx| {
            focus.focus(window, cx);
            window.draw(cx).clear(cx);
            let panel = inputs.read(cx).hover.focus.clone();
            assert_eq!(
                PanelHover::focused_guard(&panel, window, cx),
                guarded.then_some(focus)
            );
        });
    }
}

#[test]
fn the_usage_limits_heading_shows_no_usage() {
    for folded in [true, false] {
        assert_eq!(
            heading_summary(Section::Limits, Some("Claude 42%".into()), folded),
            None
        );
        assert_eq!(
            heading_summary(Section::Git, Some("main".into()), folded),
            Some("main".into())
        );
    }
    assert_eq!(
        heading_summary(Section::Workspace, Some("This Mac".into()), true),
        Some("This Mac".into())
    );
    assert_eq!(
        heading_summary(Section::Workspace, Some("This Mac".into()), false),
        None
    );
}

/// The card open beside a conversation with room for it.
const PINNED: PanelFlags = PanelFlags {
    open: true,
    pinned: true,
    available: true,
    room: true,
};

#[test]
fn unpinning_closes_the_card_at_once() {
    for room in [true, false] {
        let unpinned = PanelFlags { room, ..PINNED }.pin(false);
        assert!(!unpinned.open);
        assert!(!unpinned.pinned);
        assert!(!unpinned.pinned_here());
        assert!(!unpinned.popover_open());
        assert!(!unpinned.transient());
    }
}

#[test]
fn pinning_keeps_the_card_open_pinned() {
    let popover = PanelFlags {
        pinned: false,
        ..PINNED
    };
    assert!(popover.popover_open() && popover.transient());
    let pinned = popover.pin(true);
    assert!(pinned.open && pinned.pinned);
    assert!(pinned.pinned_here());
    assert!(!pinned.popover_open() && !pinned.transient());
}

#[test]
fn a_narrow_conversation_keeps_the_pinned_popover() {
    let narrow = PanelFlags {
        room: false,
        ..PINNED
    };
    assert!(!narrow.pinned_here());
    assert!(narrow.popover_open());
    // It honors the pin, so the pointer leaving does not close it.
    assert!(!narrow.transient());
    // Pinning from a narrow popover keeps it open as that popover.
    let pinned = PanelFlags {
        pinned: false,
        ..narrow
    }
    .pin(true);
    assert!(pinned.popover_open() && !pinned.transient());
}

#[test]
fn opening_after_unpinning_shows_a_popover() {
    let reopened = PanelFlags {
        open: true,
        ..PINNED.pin(false)
    };
    assert!(!reopened.pinned_here());
    assert!(reopened.popover_open());
    assert!(reopened.transient());
}
