//! What is attached, at the top of the composer card, as upstream's
//! `ComposerAttachmentStrip.tsx`: the images' thumbnails and the files'
//! rows, each with its ×, and the card lit while files are dragged over the
//! view. The thread view keeps what is attached, removes it and opens an
//! image in the viewer; it gives them through [`Host`].

use gpui_kit::component::tooltip::Tooltip;
use gpui_kit::component::*;
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;
use tern_composer::attachments;
use tern_composer::composer_attachments::{Kind, Staged, State};
use tern_core::label_text::composed;
use tern_l10n::Locale;
use tern_ui::look::{self, Lucide, Spinner};

use crate::intake::Preview;
use crate::text::t;

/// A thumbnail's side in the composer, upstream's `size-16`.
const TILE: f32 = 64.;
/// The group the whole view is, which a file dragged over lights the card for.
const DROP_GROUP: &str = "thread-drop";

/// The view the strip shows in: it removes an attachment, and opens the
/// images that have a thumbnail in the viewer.
pub trait Host: Sized + 'static {
    /// What the viewer steps through: the images that have a thumbnail.
    type Gallery;

    /// The viewer's items for `shown`, the images with a thumbnail in the
    /// order they were added.
    fn gallery(shown: &[&Staged<Preview>]) -> Self::Gallery;

    /// `tile`, opening `gallery` at `index` in the viewer when clicked.
    fn viewable(
        tile: Stateful<Div>,
        gallery: &Self::Gallery,
        index: usize,
        view: &WeakEntity<Self>,
    ) -> Stateful<Div>;

    /// Removes the attachment `id`, as its × does, with its chip.
    fn remove_attachment(&mut self, id: &str, window: &mut Window, cx: &mut Context<Self>);
}

/// What is attached, as upstream's `ComposerAttachmentMediaRow` and
/// `ComposerAttachmentFileList`: the images' thumbnails in the order they
/// were added, then the files. Nothing while `items` is empty.
pub fn strip<V: Host>(
    items: &[Staged<Preview>],
    locale: Locale,
    cx: &mut Context<V>,
) -> Option<AnyElement> {
    if items.is_empty() {
        return None;
    }
    // A click on a thumbnail steps through the images that have one.
    let shown: Vec<&Staged<Preview>> = items
        .iter()
        .filter(|staged| staged.kind == Kind::Image && staged.preview.is_some())
        .collect();
    let gallery = V::gallery(&shown);
    let tiles = items
        .iter()
        .filter(|staged| staged.kind == Kind::Image)
        .map(|staged| {
            let at = shown.iter().position(|shown| shown.id == staged.id);
            tile(staged, &gallery, at, cx).into_any_element()
        })
        .collect::<Vec<_>>();
    let files = items
        .iter()
        .filter(|staged| staged.kind == Kind::File)
        .map(|staged| file(staged, locale, cx).into_any_element())
        .collect::<Vec<_>>();
    Some(
        v_flex()
            .px_1()
            .pt_1()
            .when(!tiles.is_empty(), |this| {
                this.child(h_flex().flex_wrap().gap_2().mb_3().children(tiles))
            })
            .when(!files.is_empty(), |this| {
                this.child(v_flex().gap_1().mb_3().children(files))
            })
            .into_any_element(),
    )
}

/// An image's thumbnail, upstream's `size-16 rounded-lg` tile: a
/// "Preparing" band while it is read, a `danger` mark with why when it
/// was turned away, and its ×.
fn tile<V: Host>(
    staged: &Staged<Preview>,
    gallery: &V::Gallery,
    at: Option<usize>,
    cx: &mut Context<V>,
) -> impl IntoElement {
    let theme = cx.theme();
    let t = t(cx);
    let failed = match &staged.state {
        State::Failed(error) => Some(SharedString::from((t.attach_error)(error))),
        _ => None,
    };
    let content = match &staged.preview {
        // GPUI clips to a rectangle, so the image rounds its own corners.
        Some(preview) => img(preview.clone())
            .size_full()
            .rounded(theme.radius)
            .object_fit(ObjectFit::Cover)
            .into_any_element(),
        None => div()
            .size_full()
            .flex()
            .items_center()
            .justify_center()
            .text_color(theme.muted_foreground)
            .child(Icon::new(Lucide::Image).size_4())
            .into_any_element(),
    };
    let view = cx.weak_entity();
    let tile = div()
        .id(SharedString::from(format!("tile-{}", staged.id)))
        .relative()
        .flex_none()
        .size(px(TILE))
        .overflow_hidden()
        .rounded(theme.radius)
        .border_1()
        .border_color(if failed.is_some() {
            theme.danger
        } else {
            theme.border.opacity(0.8)
        })
        .bg(theme.background)
        .child(content);
    let tile = match at {
        Some(index) => V::viewable(tile, gallery, index, &view),
        None => tile,
    };
    tile.when(staged.state == State::Preparing, |this| {
        this.child(
            div()
                .absolute()
                .left_0()
                .right_0()
                .bottom_0()
                .px_1()
                .bg(theme.background.opacity(0.85))
                .text_center()
                .text_size(rems(0.625))
                .text_color(theme.foreground)
                .child(t.preparing),
        )
    })
    .when_some(failed, |this, reason| {
        this.child(
            div()
                .id(SharedString::from(format!("tile-error-{}", staged.id)))
                .absolute()
                .left_1()
                .bottom_1()
                .flex()
                .size_5()
                .items_center()
                .justify_center()
                .rounded_sm()
                .bg(theme.background.opacity(0.85))
                .text_color(theme.danger)
                .child(Icon::new(Lucide::CircleAlert).size_3())
                .tooltip(move |window, cx| Tooltip::new(reason.clone()).build(window, cx)),
        )
    })
    .child(
        div()
            .absolute()
            .top_1()
            .right_1()
            .child(remove_button(staged, cx)),
    )
}

/// The × over a thumbnail, upstream's `media-close` button at `icon-xs`.
/// Upstream draws it black at 65% with a white icon in both themes;
/// tern has no theme color for that, so it is the text color's fill
/// with the page's color for the icon.
fn remove_button<V: Host>(staged: &Staged<Preview>, cx: &mut Context<V>) -> impl IntoElement {
    let theme = cx.theme();
    let id = staged.id.clone();
    let label = SharedString::from((t(cx).remove_named)(&staged.name));
    div()
        .id(SharedString::from(format!("remove-{}", staged.id)))
        .flex()
        .size_5()
        .items_center()
        .justify_center()
        .rounded_sm()
        .border_1()
        .border_color(theme.background.opacity(0.2))
        .bg(theme.foreground.opacity(0.65))
        .text_color(theme.background)
        .shadow_sm()
        .hover(|style| style.bg(theme.foreground.opacity(0.8)))
        .cursor_pointer()
        .child(Icon::new(Lucide::X).size_3())
        .tooltip(move |window, cx| Tooltip::new(label.clone()).build(window, cx))
        .on_click(cx.listener(move |this, _, window, cx| {
            cx.stop_propagation();
            this.remove_attachment(&id, window, cx);
        }))
}

/// A file that is not an image, as a row of upstream's file list: its
/// icon, name and size, and a ×.
fn file<V: Host>(
    staged: &Staged<Preview>,
    locale: Locale,
    cx: &mut Context<V>,
) -> impl IntoElement {
    let theme = cx.theme();
    let t = t(cx);
    let id = staged.id.clone();
    let failed = match &staged.state {
        State::Failed(error) => Some(SharedString::from((t.attach_error)(error))),
        _ => None,
    };
    let size = staged
        .size_bytes()
        .map(|bytes| attachments::format_size(bytes, locale));
    let status = match (&staged.state, failed) {
        (State::Preparing, _) => Spinner::new()
            .xsmall()
            .color(theme.muted_foreground)
            .into_any_element(),
        (_, Some(reason)) => div()
            .id(SharedString::from(format!("file-error-{}", staged.id)))
            .text_color(theme.danger)
            .child(Icon::new(Lucide::CircleAlert).size_4())
            .tooltip(move |window, cx| Tooltip::new(reason.clone()).build(window, cx))
            .into_any_element(),
        _ => Icon::new(Lucide::File)
            .size_4()
            .text_color(theme.muted_foreground)
            .into_any_element(),
    };
    h_flex()
        .min_w_0()
        .gap_2()
        .py_1()
        .text_sm()
        .text_color(theme.foreground)
        .child(status)
        .child(
            div()
                .min_w_0()
                .flex_1()
                .truncate()
                .child(SharedString::from(composed(&staged.name).into_owned())),
        )
        .children(size.map(|size| {
            div()
                .flex_none()
                .text_xs()
                .text_color(theme.muted_foreground)
                .child(size)
        }))
        .child(
            look::row_icon_button(
                SharedString::from(format!("remove-file-{}", staged.id)),
                Lucide::X,
                (t.remove_named)(&staged.name),
            )
            .on_click(cx.listener(move |this: &mut V, _, window, cx| {
                cx.stop_propagation();
                this.remove_attachment(&id, window, cx)
            })),
        )
}

/// The group the view's root is, for [`drop_highlight`].
pub fn drop_group() -> &'static str {
    DROP_GROUP
}

/// Lights the composer card while files are dragged over the view.
pub fn drop_highlight(card: Stateful<Div>, cx: &App) -> Stateful<Div> {
    let ring = cx.theme().ring;
    card.group_drag_over::<ExternalPaths>(DROP_GROUP, move |style| style.border_color(ring))
}
