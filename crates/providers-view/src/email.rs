//! Account emails, masked wherever tern shows them (`o•••@example.com`)
//! and whole only while the cursor is over them. On its own, the whole
//! email is laid out with the masked one, hidden, so the email keeps the
//! same width either way and nothing moves when it shows; it never wraps
//! or shrinks, so what is around it gives way instead. In a sentence it
//! keeps no such room, which would leave a gap between the words.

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

/// `email` masked in running text, whole while the cursor is over it. Unlike
/// [`masked`] it keeps no room for the whole email, which would leave a gap
/// in the sentence; the words after it move over instead.
fn swapped(email: &str) -> AnyElement {
    div()
        .group(GROUP)
        .flex_none()
        .whitespace_nowrap()
        .child(
            div()
                .group_hover(GROUP, |style| style.hidden())
                .child(mask_email(email)),
        )
        .child(
            div()
                .hidden()
                .group_hover(GROUP, |style| style.block())
                .child(email.to_owned()),
        )
        .into_any_element()
}

/// `text`, with `email` in it [`swapped`]. The words around the email wrap
/// as text does. Plain text when there is no email or it is not in `text`.
pub fn text_with(text: &str, email: Option<&str>) -> AnyElement {
    let Some((email, before, after)) = email
        .filter(|email| !email.is_empty())
        .and_then(|email| text.split_once(email).map(|(a, b)| (email, a, b)))
    else {
        return div().child(text.to_owned()).into_any_element();
    };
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
        .child(swapped(email))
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
