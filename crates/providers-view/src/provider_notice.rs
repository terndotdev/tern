//! The notice above the composer when the provider it sends to cannot run:
//! why, what to do, and a button that checks again. Sending stays open, as
//! upstream leaves it, and the server says why it failed.
//!
//! Ported from `ProviderStatusBanner` in
//! `upstream/apps/web/src/components/chat/ProviderStatusBanner.tsx`.

use gpui_kit::component::button::{Button, ButtonVariants as _};
use gpui_kit::component::*;
use gpui_kit::*;
use tern_providers_interface::provider_status::{Notice, NoticeKind};
use tern_ui::look::{self, Lucide};

use crate::text::t;

/// Whether the server can be asked to check its providers again.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Refresh {
    Ready,
    /// A check is under way.
    Checking,
    /// No server to ask.
    Disconnected,
}

/// What `notice` says, with a button that calls `refresh` to check again.
pub fn render(
    notice: Notice,
    state: Refresh,
    refresh: impl Fn(&mut App) + 'static,
    cx: &App,
) -> AnyElement {
    let (t, theme) = (t(cx), cx.theme());
    let (icon, color) = match notice.kind {
        NoticeKind::Limited => (Lucide::TriangleAlert, theme.warning),
        _ => (Lucide::CircleAlert, theme.danger),
    };
    let title = (t.provider_notice_title)(notice.kind, &notice.provider);
    // A failed check carries the server's own reason, which says more
    // than ours. A sign-in or install has one thing to do.
    let hint = match (notice.kind, notice.detail) {
        (NoticeKind::Unavailable | NoticeKind::Limited, Some(detail)) => detail,
        (kind, _) => (t.provider_notice_hint)(kind, &notice.provider),
    };
    let refresh = Button::new("refresh-providers")
        .ghost()
        .small()
        .icon(Icon::new(Lucide::RefreshCw).size_3p5())
        .label(t.refresh_providers)
        .loading(state == Refresh::Checking)
        .disabled(state != Refresh::Ready)
        .on_click(move |_, _, cx| refresh(cx));
    h_flex()
        .id("provider-notice")
        .gap_2()
        .pl_3()
        .pr_1p5()
        .py_2()
        .rounded(px(look::RADIUS_XL))
        .border_1()
        .border_color(theme.border)
        .bg(theme.popover)
        .shadow_xs()
        .child(Icon::new(icon).size_3p5().flex_none().text_color(color))
        .child(
            v_flex()
                .flex_1()
                .min_w_0()
                .gap_0p5()
                .text_xs()
                .child(div().font_medium().child(title))
                .child(div().text_color(theme.muted_foreground).child(hint)),
        )
        .child(div().flex_none().child(refresh))
        .into_any_element()
}
