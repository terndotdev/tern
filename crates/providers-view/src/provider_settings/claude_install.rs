//! Claude Code's sign-in row while the server finds no `claude`: where the
//! install runs, its command to copy and its button, then the installer's
//! terminal with what the install waits on, as upstream's onboarding
//! terminal sits in a bordered box with a strip above it.

use gpui_kit::component::button::{Button, ButtonVariants as _};
use gpui_kit::component::*;
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;
use tern_providers::claude_install::Phase;
use tern_providers::provider_settings::Service;
use tern_ui::copy_feedback::CopyButton;
use tern_ui::look;

use super::{help_text, pt, row};
use crate::host::{InstallAsk, InstallShown, ProvidersState, ServerAsk};
use crate::text::t;

/// The row that stands in for the sign-in row of a Claude Code the server
/// did not find, with no path the user set: titled Claude Code, since it is
/// about the CLI and not the sign-in, with the consent and its buttons, or the
/// install under way.
pub(super) fn account_row(
    state: &ProvidersState,
    install: Option<&InstallShown>,
    cx: &App,
) -> AnyElement {
    let pt = pt(cx);
    let Some(install) = install else {
        let consent = (pt.claude_code_install_consent)(state.server_name.as_deref());
        // The command stays off the card; copying it shows what will run.
        let controls = h_flex()
            .gap_1p5()
            .child(
                CopyButton::new(
                    "claude-code-copy-command",
                    pt.copy_install_command,
                    state.claude_install_command.clone(),
                )
                .outline()
                .labeled(),
            )
            .child(
                Button::new("claude-code-install")
                    .outline()
                    .small()
                    .label(pt.install)
                    .disabled(!state.connected)
                    .on_click(ask(state, InstallAsk::Start)),
            );
        return row(
            super::name(Service::Claude),
            help_text(&consent, cx),
            controls.into_any_element(),
            None,
            cx,
        );
    };
    let (line, controls) = match install.phase {
        Phase::Running => (
            help_text(pt.claude_code_installing, cx),
            h_flex()
                .gap_1p5()
                .child(
                    Button::new("claude-code-check")
                        .outline()
                        .small()
                        .label(pt.check_again)
                        .on_click(ask(state, InstallAsk::LookAgain)),
                )
                .child(cancel_button(state, cx)),
        ),
        Phase::Checking => (
            help_text(pt.claude_code_looking, cx),
            h_flex().gap_1p5().child(cancel_button(state, cx)),
        ),
        Phase::NotFound => (
            div()
                .text_xs()
                .text_color(cx.theme().danger)
                .child(look::with_code((pt.claude_code_not_found)(state.shell), cx))
                .into_any_element(),
            h_flex()
                .gap_1p5()
                .child(
                    Button::new("claude-code-retry")
                        .outline()
                        .small()
                        .label(pt.retry_install)
                        .on_click(ask(state, InstallAsk::Start)),
                )
                .child(cancel_button(state, cx)),
        ),
    };
    row(
        super::name(Service::Claude),
        line,
        controls.into_any_element(),
        Some(terminal(install, cx)),
        cx,
    )
}

/// Asks this of the server that `state` is of, on a click.
fn ask(
    state: &ProvidersState,
    ask: InstallAsk,
) -> impl Fn(&ClickEvent, &mut Window, &mut App) + use<> {
    let asks = state.asks.clone();
    move |_, _, cx| asks.send(ServerAsk::InstallClaude(ask), cx)
}

fn cancel_button(state: &ProvidersState, cx: &App) -> Button {
    Button::new("claude-code-install-cancel")
        .ghost()
        .small()
        .label(t(cx).cancel)
        .on_click(ask(state, InstallAsk::Stop))
}

/// The installer's terminal in a bordered box.
fn terminal(install: &InstallShown, cx: &App) -> AnyElement {
    let theme = cx.theme();
    v_flex()
        .w_full()
        .rounded(px(look::RADIUS_LG))
        .border_1()
        .border_color(theme.border)
        .bg(theme.background)
        .overflow_hidden()
        .child(
            div()
                .h(px(256.))
                .w_full()
                .when_some(install.terminal.clone(), |this, terminal| {
                    this.child(terminal)
                }),
        )
        .into_any_element()
}
