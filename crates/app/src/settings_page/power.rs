//! The server's sleep setting.
use gpui_kit::component::button::Button;
use gpui_kit::component::menu::{DropdownMenu as _, PopupMenuItem};
use gpui_kit::component::*;
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;
use tern_protocol::server::{PreventSleep, SettingsPatch};
use tern_ui::look;

use crate::{l10n::t, workspace};

pub(super) fn row(cx: &App) -> AnyElement {
    let t = t(cx);
    let settings = super::server_settings(cx);
    let control = match settings.and_then(|s| s.prevent_sleep) {
        Some(mode) => picker(mode, cx),
        None => div()
            .text_xs()
            .text_color(cx.theme().muted_foreground)
            .child(if settings.is_some() {
                t.sleep_unsupported
            } else {
                t.not_connected
            })
            .into_any_element(),
    };

    // Let the picker move below the description when space gets tight.
    h_flex()
        .w_full()
        .min_h(px(look::SETTING_ROW_HEIGHT))
        .flex_wrap()
        .gap_x_6()
        .gap_y_2()
        .py_2()
        .border_b_1()
        .border_color(cx.theme().border)
        .child(
            v_flex()
                .flex_1()
                .flex_basis(px(200.))
                .min_w_0()
                .gap_0p5()
                .child(div().text_sm().font_medium().child(t.setting_sleep))
                .child(
                    div()
                        .text_xs()
                        .text_color(cx.theme().muted_foreground)
                        .child(look::with_code(t.setting_sleep_help, cx)),
                ),
        )
        .child(div().flex_none().child(control))
        .into_any_element()
}

fn picker(current: PreventSleep, cx: &App) -> AnyElement {
    let t = t(cx);
    let label = move |mode| match mode {
        PreventSleep::Off => t.sleep_off,
        PreventSleep::PluggedIn => t.sleep_plugged_in,
        PreventSleep::Always => t.sleep_always,
    };
    let options = [
        PreventSleep::Off,
        PreventSleep::PluggedIn,
        PreventSleep::Always,
    ];
    // Measure every translation in the button's own font. Only the selected
    // label contributes height, so switching modes never shifts the row.
    let labels = v_flex().flex_none().children(options.map(|mode| {
        div()
            .when(mode != current, |el| el.h_0().invisible())
            .child(label(mode))
    }));
    Button::new("prevent-sleep")
        .outline()
        .small()
        .accessibility_label(label(current))
        .child(labels)
        .dropdown_caret(true)
        .dropdown_menu_with_anchor(Anchor::TopRight, move |menu, _, _| {
            options.into_iter().fold(menu, |menu, mode| {
                menu.item(
                    PopupMenuItem::new(label(mode))
                        .checked(mode == current)
                        .on_click(move |_, _, cx| {
                            workspace::update_server_settings(
                                SettingsPatch {
                                    prevent_sleep: Some(mode),
                                    ..Default::default()
                                },
                                cx,
                            )
                        }),
                )
            })
        })
        .into_any_element()
}
