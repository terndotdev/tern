//! The server on this Mac, which tern runs itself (`crate::front`): adding
//! it to the servers tern follows, on launch and from the connect form, and
//! what the connect form says about it.

use gpui_kit::component::button::Button;
use gpui_kit::component::*;
use gpui_kit::*;
use tern_connections::local_server::{self, PLACEHOLDER_TOKEN};
use tern_connections::saved;
use tern_connections::servers::ServerKey;
use tern_core::Endpoint;
use tern_ui::look::Lucide;

use crate::host::Host;
use crate::prefs;
use crate::text::t;

/// The origin this Mac's server is kept under.
pub fn local_origin(cx: &App) -> String {
    local_server::home_origin(local_server::home_port(prefs::get(cx).local_port))
}

/// Adds this Mac's server on launch, unless tern follows it already or the
/// user removed it.
pub fn add_local_on_launch<H: Host>(this: &mut H, cx: &mut Context<H>) {
    let origin = local_origin(cx);
    if this.follows(&ServerKey(origin.clone())) || prefs::get(cx).dismissed_local.contains(&origin)
    {
        return;
    }
    add_local(this, cx);
}

/// Adds this Mac's server and connects to it. Beside other servers it joins
/// the sidebar, leaving the one on screen.
pub fn add_local<H: Host>(this: &mut H, cx: &mut Context<H>) {
    if this.connect_form().saving_local {
        return;
    }
    this.connect_form_mut().saving_local = true;
    let endpoint = Endpoint {
        origin: local_origin(cx),
        bearer_token: PLACEHOLDER_TOKEN.to_owned(),
    };
    let saving = cx.background_executor().spawn(async move {
        let result = saved::add_beside(&endpoint);
        (endpoint, result)
    });
    cx.spawn(async move |this, cx| {
        let (endpoint, result) = saving.await;
        let _ = this.update(cx, |this, cx| {
            this.connect_form_mut().saving_local = false;
            if let Err(error) = result {
                this.show_notice((t(cx).connected_but_unsaved)(&error.to_string()).into());
            }
            prefs::set_local_dismissed(&endpoint.origin, false, cx);
            if this.following_any() {
                this.follow(endpoint, cx);
            } else {
                this.connect(endpoint, cx);
            }
        });
    })
    .detach();
}

/// What the connect form says about this Mac's server while tern does not
/// follow it, above the fields to pair with another.
pub fn render_local<H: Host>(this: &H, workspace: WeakEntity<H>, cx: &App) -> Option<AnyElement> {
    if this.follows(&ServerKey(local_origin(cx))) {
        return None;
    }
    let (theme, t) = (cx.theme(), t(cx));
    let add = Button::new("local-add")
        .outline()
        .small()
        .label(t.local_add)
        .on_click(move |_, window, cx| {
            let _ = workspace.update(cx, |this, cx| {
                // Added from the dialog that adds a server, which it ends.
                if std::mem::take(&mut this.connect_form_mut().adding_server)
                    && window.has_active_dialog(cx)
                {
                    window.close_dialog(cx);
                }
                add_local(this, cx);
            });
        });
    Some(
        h_flex()
            .gap_2p5()
            .px_3()
            .py_2p5()
            .rounded(theme.radius_lg)
            .border_1()
            .border_color(theme.border)
            .child(
                Icon::new(Lucide::Laptop)
                    .size_4()
                    .flex_none()
                    .text_color(theme.muted_foreground),
            )
            .child(div().flex_1().min_w_0().text_sm().child(t.local_offer))
            // In a narrow pane the line wraps, and the button keeps its width.
            .child(div().flex_none().child(add))
            .into_any_element(),
    )
}
