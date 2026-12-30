//! What a blank tab shows, as upstream's `PreviewEmptyState`: the local
//! servers listening now, each a row that opens it here with a button that
//! stops it, or a hint to type a URL or start a dev server.

use gpui_kit::component::button::{Button, ButtonVariants as _};
use gpui_kit::component::*;
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;
use tern_preview::address::Target;
use tern_preview::servers::{is_threads, reachable};
use tern_protocol::preview::DiscoveredLocalServer;
use tern_ui::look::{self, Lucide};

use super::{PreviewPanel, listed};
use crate::text::t;

impl PreviewPanel {
    pub(super) fn render_servers(&mut self, cx: &mut Context<Self>) -> AnyElement {
        let t = t(cx);
        let servers = listed(&self.servers, self.surroundings.thread.as_ref());
        let hint = |message: &'static str| -> SharedString {
            if t.permission_hint.is_empty() {
                message.into()
            } else {
                format!("{message}\n{}", t.permission_hint).into()
            }
        };
        if servers.is_empty() {
            return look::empty_state(
                Lucide::Globe,
                t.no_preview,
                Some(hint(t.no_preview_hint)),
                cx,
            )
            .into_any_element();
        }
        let rows: Vec<AnyElement> = servers
            .iter()
            .enumerate()
            .map(|(index, server)| self.server_row(index, server, cx))
            .collect();
        let theme = cx.theme();
        div()
            .id("preview-servers")
            .size_full()
            .overflow_y_scroll()
            .px_5()
            .py_8()
            .child(
                v_flex()
                    .mx_auto()
                    .w_full()
                    .max_w(px(576.))
                    .gap_3()
                    .child(
                        h_flex()
                            .gap_2()
                            .items_center()
                            .text_sm()
                            .font_medium()
                            .text_color(theme.muted_foreground)
                            .child(Icon::new(Lucide::RadioTower).size_4())
                            .child(t.local_servers),
                    )
                    .child(
                        v_flex()
                            .rounded(px(look::RADIUS_LG))
                            .border_1()
                            .border_color(theme.border)
                            .overflow_hidden()
                            .children(rows),
                    )
                    .child(
                        div()
                            .px_1()
                            .text_xs()
                            .text_color(theme.muted_foreground)
                            .child(hint(t.local_servers_hint)),
                    )
                    .when_some(self.stop_error.clone(), |list, error| {
                        list.child(div().px_1().text_xs().text_color(theme.danger).child(error))
                    }),
            )
            .into_any_element()
    }

    fn server_row(
        &self,
        index: usize,
        server: &DiscoveredLocalServer,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let t = t(cx);
        let theme = cx.theme();
        let title = server
            .process_name
            .clone()
            .filter(|name| !name.trim().is_empty())
            .unwrap_or_else(|| t.listening.into());
        let mine = is_threads(server, self.surroundings.thread.as_ref());
        let url = reachable(&server.url, self.surroundings.server_host.as_deref());
        let stopping = server
            .pid
            .is_some_and(|pid| self.stopping.contains(&(pid, server.port)));
        let stop = server.pid.map(|_| {
            let server = server.clone();
            Button::new(("preview-stop-server", index))
                .ghost()
                .xsmall()
                .icon(Icon::new(Lucide::CircleStop).size_3p5())
                .tooltip(t.stop_server)
                .loading(stopping)
                .disabled(stopping)
                .on_click(cx.listener(move |this, _, _, cx| {
                    cx.stop_propagation();
                    this.stop_server(&server, cx);
                }))
        });
        h_flex()
            .id(("preview-server", index))
            .h(px(52.))
            .px_3()
            .gap_3()
            .items_center()
            .cursor_pointer()
            .when(index > 0, |row| row.border_t_1().border_color(theme.border))
            .hover(|row| row.bg(theme.accent.opacity(0.6)))
            .on_click(cx.listener(move |this, _, window, cx| {
                this.open(Target::Web(url.clone()), window, cx);
            }))
            .child(
                div()
                    .flex()
                    .flex_none()
                    .size_8()
                    .items_center()
                    .justify_center()
                    .rounded(theme.radius)
                    .bg(theme.muted)
                    .text_color(if mine {
                        theme.primary
                    } else {
                        theme.muted_foreground
                    })
                    .child(Icon::new(Lucide::Globe).size_4()),
            )
            .child(
                v_flex()
                    .flex_1()
                    .min_w_0()
                    .child(
                        div()
                            .truncate()
                            .text_sm()
                            .font_medium()
                            .text_color(theme.foreground)
                            .child(title),
                    )
                    .child(
                        div()
                            .truncate()
                            .text_xs()
                            .text_color(theme.muted_foreground)
                            .child(format!("{}:{}", server.host, server.port)),
                    ),
            )
            .children(stop)
            .into_any_element()
    }
}
