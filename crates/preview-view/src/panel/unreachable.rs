//! The page a failed load leaves, as upstream's `PreviewUnreachable`: the
//! host and why, what to check under "Details", and "Reload".

use gpui_kit::component::button::{Button, ButtonVariants as _};
use gpui_kit::component::*;
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;
use tern_preview::access::Wants;
use tern_preview::failure::Failure;
use tern_ui::look::Lucide;

use super::PreviewPanel;
use crate::text::t;

impl PreviewPanel {
    pub(super) fn render_unreachable(
        &mut self,
        url: &str,
        failure: &Failure,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let t = t(cx);
        let theme = cx.theme();
        let host = url::Url::parse(url)
            .ok()
            .and_then(|url| match url.scheme() {
                "file" => url
                    .to_file_path()
                    .ok()
                    .map(|path| path.display().to_string()),
                _ => url.host_str().map(|host| match url.port() {
                    Some(port) => format!("{host}:{port}"),
                    None => host.to_owned(),
                }),
            })
            .unwrap_or_else(|| url.to_owned());
        let certificate =
            self.session
                .borrow()
                .question()
                .cloned()
                .and_then(|asked| match asked.wants {
                    Wants::Certificate(problem) => Some((asked, problem)),
                    Wants::Permission(_) => None,
                });
        let reason = certificate.as_ref().map_or_else(
            || t.failure(failure),
            |(_, problem)| t.certificate_problem(*problem).to_string(),
        );
        let details = self.details_open.then(|| {
            v_flex()
                .mt_6()
                .p_4()
                .gap_1()
                .rounded(theme.radius_lg)
                .border_1()
                .border_color(theme.border)
                .bg(theme.muted.opacity(0.4))
                .text_sm()
                .child(
                    div()
                        .mb_1()
                        .font_medium()
                        .text_color(theme.foreground)
                        .child(t.try_heading),
                )
                .children(
                    [t.try_connection, t.try_dev_server, t.try_proxy].map(|line| {
                        div()
                            .text_color(theme.muted_foreground)
                            .child(format!("• {line}"))
                    }),
                )
        });
        div()
            .id("preview-unreachable")
            .size_full()
            .overflow_y_scroll()
            .child(
                v_flex()
                    .mx_auto()
                    .w_full()
                    .max_w(px(576.))
                    .min_h_full()
                    .px_8()
                    .py_12()
                    .child(
                        Icon::new(Lucide::Unplug)
                            .size_12()
                            .mb_6()
                            .text_color(theme.muted_foreground.opacity(0.7)),
                    )
                    .child(
                        div()
                            .mb_3()
                            .text_2xl()
                            .font_semibold()
                            .text_color(theme.foreground)
                            .child(t.unreachable),
                    )
                    .child(
                        div()
                            .text_sm()
                            .line_height(relative(1.625))
                            .text_color(theme.muted_foreground)
                            .child(
                                StyledText::new(format!("{host}: {reason}.")).with_highlights([(
                                    0..host.len(),
                                    HighlightStyle {
                                        color: Some(theme.foreground),
                                        font_weight: Some(FontWeight::SEMIBOLD),
                                        ..HighlightStyle::default()
                                    },
                                )]),
                            ),
                    )
                    .when(certificate.is_some(), |page| {
                        page.child(
                            div()
                                .mt_3()
                                .text_sm()
                                .text_color(theme.muted_foreground)
                                .child(t.certificate_scope)
                                .when(!t.isolated_pages.is_empty(), |note| {
                                    note.child(format!(" {}", t.isolated_pages))
                                }),
                        )
                    })
                    .children(details)
                    .child(
                        h_flex()
                            .mt_auto()
                            .pt_8()
                            .gap_2()
                            .child(
                                Button::new("preview-details")
                                    .outline()
                                    .small()
                                    .label(if self.details_open {
                                        t.hide_details
                                    } else {
                                        t.details
                                    })
                                    .on_click(cx.listener(|this, _, _, cx| {
                                        this.details_open = !this.details_open;
                                        cx.notify();
                                    })),
                            )
                            .flex_wrap()
                            .child(div().flex_1())
                            .when_some(certificate, |row, (question, _)| {
                                row.child(
                                    Button::new("preview-trust")
                                        .outline()
                                        .small()
                                        .label(t.open_anyway)
                                        .on_click(cx.listener(move |this, _, _, cx| {
                                            this.decide(&question, true, cx)
                                        })),
                                )
                            })
                            .child(
                                Button::new("preview-reload")
                                    .primary()
                                    .small()
                                    .label(t.reload)
                                    .on_click(
                                        cx.listener(|this, _, window, cx| this.reload(window, cx)),
                                    ),
                            ),
                    ),
            )
            .into_any_element()
    }
}
