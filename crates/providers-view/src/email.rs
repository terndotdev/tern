//! Account emails, masked wherever tern shows them (`o•••@example.com`)
//! and whole only while the cursor is over them. On its own, the whole
//! email is laid out with the masked one, hidden, so the email keeps the
//! same width either way and nothing moves when it shows; it never wraps
//! or shrinks, so what is around it gives way instead. In a sentence it
//! keeps no such room, which would leave a gap between the words.

use std::panic::Location;

use gpui_kit::*;
use tern_providers::provider_settings::mask_email;

/// The hover group of one email, the nearest of which its parts follow.
const GROUP: &str = "account-email";

/// `email`, masked until the cursor is over it. Both forms are stacked in
/// one column, the masked one with no height of its own so it draws over
/// the whole one, which makes the column as wide as the wider of the two.
pub fn masked(email: &str) -> AnyElement {
    div()
        .group(GROUP)
        .flex()
        .flex_col()
        .flex_none()
        .whitespace_nowrap()
        .child(
            div()
                .h_0()
                .group_hover(GROUP, |style| style.invisible())
                .child(mask_email(email)),
        )
        .child(
            div()
                .invisible()
                .group_hover(GROUP, |style| style.visible())
                .child(email.to_owned()),
        )
        .into_any_element()
}

/// `email`, masked until the cursor is over it. Both forms are stacked in
/// one column. Both forms contribute their width before either one is
/// truncated, and the whole address supplies the row's height.
pub fn masked_in_account_row(email: &str) -> AnyElement {
    let masked = mask_email(email);
    div()
        .group(GROUP)
        .relative()
        .flex()
        .flex_col()
        .flex_none()
        .min_w_0()
        .max_w_full()
        .whitespace_nowrap()
        .child(div().h_0().invisible().child(masked.clone()))
        .child(
            div()
                .absolute()
                .top_0()
                .left_0()
                .right_0()
                .truncate()
                .group_hover(GROUP, |style| style.invisible())
                .child(masked),
        )
        .child(
            div()
                .truncate()
                .invisible()
                .group_hover(GROUP, |style| style.visible())
                .child(email.to_owned()),
        )
        .into_any_element()
}

/// An email masked in running text, whole while the cursor is over it. Unlike
/// [`masked`] it keeps no room for the whole email, which would leave a gap
/// in the sentence; the words after it move over instead.
///
/// The two forms take different room, so which one shows is settled before the
/// frame is laid out. A `group_hover` style cannot swap them with `hidden` and
/// `block`: GPUI knows the hover only as it paints, and panics at a child that
/// was hidden until then (#1592).
#[derive(IntoElement)]
struct Swapped {
    id: ElementId,
    email: SharedString,
}

impl RenderOnce for Swapped {
    fn render(self, window: &mut Window, cx: &mut App) -> impl IntoElement {
        let shown = window.use_keyed_state(self.id, cx, |_, _| Shown(None));
        let (text, form) = if shown.read(cx).0.is_some() {
            (self.email, "whole-email")
        } else {
            (mask_email(&self.email).into(), "masked-email")
        };
        div()
            .relative()
            .flex_none()
            .whitespace_nowrap()
            .debug_selector(move || form.into())
            .child(text)
            .child(
                canvas(
                    |bounds, window, _| window.insert_hitbox(bounds, HitboxBehavior::Normal),
                    move |_, hitbox, window, _| follow_cursor(hitbox, shown, window),
                )
                .absolute()
                .inset_0(),
            )
    }
}

/// Where a [`Swapped`] email was when the cursor came over it, while it shows
/// whole. The whole email can be shorter than the masked one, or move to the
/// next line for want of room, and would turn back at once if only the place
/// it has now counted.
struct Shown(Option<Bounds<Pixels>>);

impl Shown {
    fn set(this: &Entity<Self>, at: Option<Bounds<Pixels>>, cx: &mut App) {
        if this.read(cx).0 != at {
            this.update(cx, |this, cx| {
                this.0 = at;
                cx.notify();
            });
        }
    }
}

/// Shows the email at `hitbox` whole while the cursor is over it.
fn follow_cursor(hitbox: Hitbox, shown: Entity<Shown>, window: &mut Window) {
    let (scrolled, left) = (shown.clone(), shown.clone());
    window.on_mouse_event(move |event: &MouseMoveEvent, phase, window, cx| {
        if phase != DispatchPhase::Capture {
            return;
        }
        let from = shown.read(cx).0;
        let over = !cx.has_active_drag()
            && (hitbox.is_hovered(window)
                || from.is_some_and(|from| from.contains(&event.position)));
        let place = || hitbox.bounds.intersect(&hitbox.content_mask.bounds);
        Shown::set(&shown, over.then(|| from.unwrap_or_else(place)), cx);
    });
    // Neither moves the cursor, but the email may no longer be under it.
    window.on_mouse_event(move |_: &ScrollEvent, phase, _, cx| {
        if phase == DispatchPhase::Capture {
            Shown::set(&scrolled, None, cx);
        }
    });
    window.on_mouse_event(move |_: &MouseExitEvent, phase, _, cx| {
        if phase == DispatchPhase::Capture {
            Shown::set(&left, None, cx);
        }
    });
}

/// `text`, with `email` in it [`Swapped`]. The words around the email wrap
/// as text does. Plain text when there is no email or it is not in `text`.
///
/// Whether the email shows whole is kept by the line that calls this and the
/// email, so the rows of a list need ids of their own.
#[track_caller]
pub fn text_with(text: &str, email: Option<&str>) -> AnyElement {
    let Some((email, before, after)) = email
        .filter(|email| !email.is_empty())
        .and_then(|email| text.split_once(email).map(|(a, b)| (email, a, b)))
    else {
        return div().child(text.to_owned()).into_any_element();
    };
    let id = (
        ElementId::from(Location::caller()),
        SharedString::from(email),
    );
    let words = |part: &str| {
        part.split_inclusive(' ')
            .map(|word| div().whitespace_nowrap().child(word.to_owned()))
            .collect::<Vec<_>>()
    };
    div()
        .flex()
        .flex_row()
        .flex_wrap()
        .children(words(before))
        .child(Swapped {
            id: id.into(),
            email: email.to_owned().into(),
        })
        .children(words(after))
        .into_any_element()
}

/// An account's name: its email [`masked`], or the name the user gave it,
/// cut short when it runs out of room.
pub fn name(text: &str, email: bool) -> AnyElement {
    if email {
        masked(text)
    } else {
        div()
            .min_w_0()
            .truncate()
            .child(text.to_owned())
            .into_any_element()
    }
}

#[cfg(test)]
mod tests;
