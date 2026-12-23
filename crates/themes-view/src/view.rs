use gpui_kit::component::button::{Button, ButtonVariants as _};
use gpui_kit::component::color_picker::ColorPicker;
use gpui_kit::component::input::{Input, Textarea};
use gpui_kit::component::text::TextView;
use gpui_kit::component::{
    ActiveTheme as _, Disableable as _, Icon, Selectable as _, Sizable as _, StyledExt as _,
    ThemeMode, h_flex, v_flex,
};
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;
use tern_ui::look::{self, Lucide};
use tern_ui::theme::custom::{CustomTheme, MODES, Palette, Role, import_theme, role, roles};

use super::editor::{Draft, ESSENTIALS, Group};
use super::{Error, Panel, ThemesView, library, text};

impl Render for ThemesView {
    /// The custom themes under a heading as a settings row's, with the
    /// library or the editor below it and the row's line under them.
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let panel = match &self.panel {
            Panel::Library { .. } => self.library(cx),
            Panel::Import(input) => self.import_panel(input, cx),
            Panel::Edit(draft) => self.editor(draft, cx),
        };
        let body = v_flex()
            .w_full()
            .gap_3()
            .py_3()
            .children(
                self.error
                    .as_ref()
                    .map(|error| error_line(text::error(error, cx), cx)),
            )
            .child(panel);
        let (t, theme) = (text(cx), cx.theme());
        v_flex()
            .w_full()
            .pt_2()
            .border_b_1()
            .border_color(theme.border)
            .child(
                v_flex()
                    .min_h(px(look::SETTING_ROW_HEIGHT - 16.))
                    .justify_center()
                    .gap_0p5()
                    .child(div().text_sm().font_medium().child(t.title))
                    .child(
                        div()
                            .text_xs()
                            .text_color(theme.muted_foreground)
                            .child(t.help),
                    ),
            )
            .child(body)
    }
}

impl ThemesView {
    fn library(&self, cx: &mut Context<Self>) -> Div {
        let t = text(cx);
        let library = self.app.library(cx);
        let active = cx.theme().mode;
        v_flex()
            .gap_4()
            .child(
                h_flex()
                    .gap_2()
                    .flex_wrap()
                    .child(
                        action("new-theme", t.new)
                            .primary()
                            .icon(Lucide::Plus)
                            .on_click(cx.listener(move |this, _, window, cx| {
                                this.open_editor(
                                    CustomTheme::new(active),
                                    None,
                                    active,
                                    window,
                                    cx,
                                );
                            })),
                    )
                    .child(
                        action("import-theme", t.import)
                            .outline()
                            .icon(Lucide::FolderOpen)
                            .on_click(
                                cx.listener(|this, _, window, cx| this.open_import(window, cx)),
                            ),
                    ),
            )
            .child(
                v_flex()
                    .gap_2()
                    .child(self.theme_entry(0, None, &library, cx))
                    .children(
                        library.themes().enumerate().map(|(idx, theme)| {
                            self.theme_entry(idx + 1, Some(theme), &library, cx)
                        }),
                    ),
            )
    }

    /// One theme with the light and dark variants it has. `custom` is `None`
    /// for the built-in theme, which has both.
    fn theme_entry(
        &self,
        idx: usize,
        custom: Option<&CustomTheme>,
        library: &library::Library,
        cx: &mut Context<Self>,
    ) -> Div {
        let t = text(cx);
        let builtin = Palette::default();
        let variants: Vec<(ThemeMode, &Palette, bool)> = MODES
            .into_iter()
            .filter_map(|mode| {
                let palette = match custom {
                    Some(theme) => theme.palette(mode)?,
                    None => &builtin,
                };
                Some((mode, palette, library.selected(mode) == custom))
            })
            .collect();
        let in_use = variants.iter().all(|(_, _, chosen)| *chosen);
        let use_label = match variants.as_slice() {
            [(mode, ..)] if mode.is_dark() => t.use_dark,
            [_] => t.use_light,
            _ => t.use_both,
        };
        let name = custom.map_or(SharedString::from(library::BUILT_IN_NAME), |theme| {
            theme.name.clone().into()
        });
        let custom_name = custom.map(|theme| theme.name.clone());
        let id = |action: &str| SharedString::from(format!("theme-{idx}-{action}"));
        let confirming = custom.is_some_and(|theme| self.panel.confirms_delete(theme));
        let active = cx.theme().mode;
        let header = h_flex()
            .gap_2()
            .flex_wrap()
            .child(
                h_flex()
                    .flex_1()
                    .min_w(px(120.))
                    .gap_2()
                    .child(
                        div()
                            .min_w_0()
                            .truncate()
                            .text_sm()
                            .font_medium()
                            .child(name.clone()),
                    )
                    .when(custom.is_none(), |row| row.child(hint(t.built_in, cx))),
            )
            .child(
                h_flex()
                    .gap_1()
                    .child(
                        action(id("use"), if in_use { t.selected } else { t.use_theme })
                            .outline()
                            .when(in_use, |button| button.icon(Lucide::Check))
                            .selected(in_use)
                            .disabled(in_use)
                            .tooltip(use_label)
                            .accessibility_label(format!("{use_label}: {name}"))
                            .on_click(cx.listener({
                                let custom_name = custom_name.clone();
                                move |this, _, _, cx| {
                                    let result = this.change(
                                        |library| library.use_theme(custom_name.as_deref()),
                                        cx,
                                    );
                                    this.finish(result, cx);
                                }
                            })),
                    )
                    .when_some(custom.filter(|_| confirming), |row, custom| {
                        let deleting = custom.clone();
                        row.child(self.cancel_button(cx)).child(
                            action(id("confirm-delete"), t.delete)
                                .danger()
                                .accessibility_label(format!("{}: {name}", t.delete))
                                .on_click(cx.listener(move |this, _, _, cx| {
                                    let result =
                                        this.change(|library| library.delete(&deleting), cx);
                                    this.finish(result, cx);
                                })),
                        )
                    })
                    .when_some(custom.filter(|_| !confirming).cloned(), |row, custom| {
                        let deleting = custom.clone();
                        let mode = library::editor_mode(&custom, active);
                        row.child(action(id("edit"), t.edit).ghost().on_click(cx.listener(
                            move |this, _, window, cx| {
                                this.open_editor(
                                    custom.clone(),
                                    Some(custom.clone()),
                                    mode,
                                    window,
                                    cx,
                                );
                            },
                        )))
                        .child(
                            action(id("delete"), t.delete).ghost().on_click(cx.listener(
                                move |this, _, _, cx| this.confirm_delete(deleting.clone(), cx),
                            )),
                        )
                    }),
            );
        v_flex()
            .gap_2()
            .p_3()
            .rounded(cx.theme().radius_lg)
            .border_1()
            .border_color(cx.theme().border)
            .child(header)
            .when(confirming, |entry| entry.child(hint(t.delete_help, cx)))
            .child(
                h_flex()
                    .gap_2()
                    .flex_wrap()
                    .children(variants.into_iter().map(|(mode, palette, chosen)| {
                        self.variant(idx, &name, mode, palette, chosen, custom_name.clone(), cx)
                    })),
            )
    }

    /// One variant of a theme, which chooses it for that appearance only.
    #[expect(
        clippy::too_many_arguments,
        reason = "a variant is drawn from its theme's parts"
    )]
    fn variant(
        &self,
        idx: usize,
        theme: &str,
        mode: ThemeMode,
        palette: &Palette,
        chosen: bool,
        custom_name: Option<String>,
        cx: &mut Context<Self>,
    ) -> Button {
        let t = text(cx);
        let label = mode_label(mode, cx);
        let help = if mode.is_dark() {
            t.use_dark
        } else {
            t.use_light
        };
        Button::new(SharedString::from(format!("theme-{idx}-{}", mode.name())))
            .small()
            .outline()
            .selected(chosen)
            .toggled(chosen)
            .tooltip(help)
            .accessibility_label(format!("{theme}, {label}"))
            .child(
                h_flex()
                    .gap_2()
                    .child(
                        Icon::new(if mode.is_dark() {
                            Lucide::Moon
                        } else {
                            Lucide::Sun
                        })
                        .size_3p5(),
                    )
                    .child(label)
                    .child(swatches(palette, mode, cx))
                    .when(chosen, |row| row.child(Icon::new(Lucide::Check).size_3p5())),
            )
            .on_click(cx.listener(move |this, _, _, cx| {
                if chosen {
                    return;
                }
                let result =
                    this.change(|library| library.select(mode, custom_name.as_deref()), cx);
                this.finish(result, cx);
            }))
    }

    fn editor(&self, draft: &Draft, cx: &mut Context<Self>) -> Div {
        let t = text(cx);
        let advanced = draft.advanced.is_some();
        let name = draft.name.read(cx).value();
        v_flex()
            .gap_4()
            .child(
                h_flex()
                    .gap_2()
                    .flex_wrap()
                    .child(div().text_sm().font_semibold().child(t.edit_title))
                    .child(div().flex_1())
                    .child(self.cancel_button(cx))
                    .child(
                        action("save-theme", t.save)
                            .primary()
                            .disabled(name.trim().is_empty() || draft.error.is_some())
                            .on_click(cx.listener(|this, _, _, cx| this.save(cx))),
                    ),
            )
            .child(
                v_flex()
                    .gap_1()
                    .child(hint(t.name, cx))
                    .child(Input::new(&draft.name).aria_label(t.name).small()),
            )
            .child(
                h_flex()
                    .gap_2()
                    .flex_wrap()
                    .children(MODES.map(|mode| {
                        let label = if draft.theme.palette(mode).is_some() {
                            mode_label(mode, cx)
                        } else if mode.is_dark() {
                            t.add_dark
                        } else {
                            t.add_light
                        };
                        action(("preview-mode", usize::from(mode.is_dark())), label)
                            .outline()
                            .selected(draft.mode == mode)
                            .on_click(cx.listener(move |this, _, _, cx| this.edit_mode(mode, cx)))
                    }))
                    .child(div().flex_1())
                    .child(hint(t.preview, cx)),
            )
            .child(
                h_flex()
                    .gap_1()
                    .flex_wrap()
                    .children(Group::ALL.into_iter().enumerate().map(|(idx, group)| {
                        action(("theme-group", idx), text::group(group, cx))
                            .ghost()
                            .selected(!advanced && draft.group == group)
                            .on_click(cx.listener(move |this, _, _, cx| this.edit_group(group, cx)))
                    }))
                    .child(
                        action("theme-css", "CSS")
                            .ghost()
                            .selected(advanced)
                            .on_click(cx.listener(|this, _, window, cx| {
                                this.edit_declarations(window, cx)
                            })),
                    ),
            )
            .children(
                draft
                    .error
                    .as_ref()
                    .map(|error| error_line(text::palette_error(error, cx), cx)),
            )
            .child(if let Some((input, _)) = &draft.advanced {
                v_flex().gap_2().child(hint(t.css_help, cx)).child(
                    Textarea::new(input)
                        .aria_label("CSS")
                        .font_family(cx.theme().mono_font_family.clone()),
                )
            } else {
                let roles: Vec<Role> = if draft.group == Group::Essentials {
                    ESSENTIALS.iter().copied().filter_map(role).collect()
                } else {
                    roles()
                        .iter()
                        .copied()
                        .filter(|role| draft.group.includes(*role))
                        .collect()
                };
                v_flex()
                    .gap_3()
                    .when(draft.group == Group::Syntax, |list| {
                        list.child(code_sample(t.code_sample))
                    })
                    .child(
                        v_flex().children(
                            roles
                                .into_iter()
                                .map(|role| self.color_row(draft, role, cx)),
                        ),
                    )
            })
    }

    fn color_row(&self, draft: &Draft, role: Role, cx: &mut Context<Self>) -> Div {
        let token = role.token();
        let label = text::role(&token, cx);
        let color = draft.palette().color(role, draft.mode);
        let row = h_flex()
            .gap_2()
            .min_h(px(36.))
            .border_b_1()
            .border_color(cx.theme().border)
            .child(div().flex_1().min_w_0().text_sm().child(label.clone()));
        if let Some(control) = draft.color.as_ref().filter(|control| control.role == role) {
            row.child(
                action("reset-theme-color", text(cx).reset)
                    .ghost()
                    .on_click(
                        cx.listener(move |this, _, window, cx| this.reset_role(role, window, cx)),
                    ),
            )
            .child(
                div()
                    .w(px(105.))
                    .child(Input::new(&control.hex).aria_label(label.clone()).small()),
            )
            .child(
                ColorPicker::new(&control.picker)
                    .small()
                    .anchor(Anchor::TopRight)
                    .accessibility_label(label),
            )
        } else {
            row.child(
                action(SharedString::from(token), color.hex())
                    .outline()
                    .child(swatch(color.to_hsla(), cx))
                    .on_click(
                        cx.listener(move |this, _, window, cx| this.edit_role(role, window, cx)),
                    ),
            )
        }
    }

    fn import_panel(
        &self,
        input: &Entity<gpui_kit::component::input::TextareaState>,
        cx: &mut Context<Self>,
    ) -> Div {
        let t = text(cx);
        let input_for_preview = input.clone();
        let waiting = self.reading.is_some();
        v_flex()
            .gap_3()
            .child(div().text_sm().font_semibold().child(t.import))
            .child(hint(t.import_help, cx))
            .child(
                Textarea::new(input)
                    .aria_label(t.json)
                    .font_family(cx.theme().mono_font_family.clone()),
            )
            .child(
                h_flex()
                    .gap_2()
                    .flex_wrap()
                    .child(
                        action("choose-theme-file", t.choose_file)
                            .outline()
                            .loading(waiting)
                            .disabled(waiting)
                            .on_click(
                                cx.listener(|this, _, window, cx| this.choose_file(window, cx)),
                            ),
                    )
                    .child(div().flex_1())
                    .child(self.cancel_button(cx))
                    .child(
                        action("preview-import", t.import_preview)
                            .primary()
                            .disabled(waiting || input.read(cx).value().trim().is_empty())
                            .on_click(cx.listener(move |this, _, window, cx| {
                                let result =
                                    import_theme(input_for_preview.read(cx).value().as_str())
                                        .map_err(Error::from);
                                this.import(result, window, cx);
                            })),
                    ),
            )
    }

    fn cancel_button(&self, cx: &Context<Self>) -> Button {
        action("cancel-theme-edit", text(cx).cancel)
            .ghost()
            .on_click(cx.listener(|this, _, _, cx| {
                this.dismiss(cx);
            }))
    }
}

fn action(id: impl Into<ElementId>, label: impl Into<SharedString>) -> Button {
    Button::new(id).small().label(label)
}

fn swatches(palette: &Palette, mode: ThemeMode, cx: &App) -> Div {
    h_flex().gap_1().flex_none().children(
        [
            "ui.background",
            "ui.primary.background",
            "ui.sidebar.background",
            "ui.foreground",
        ]
        .into_iter()
        .filter_map(role)
        .map(|role| swatch(palette.color(role, mode).to_hsla(), cx)),
    )
}

/// Code in the colors being edited, which the live preview recolors as they
/// change.
fn code_sample(label: &'static str) -> Stateful<Div> {
    const SAMPLE: &str = "```rust
/// A harbor and how deep it is.
#[derive(Debug)]
struct Harbor<'a> {
    name: &'a str,
    depth: u32,
}

const LIMIT: u32 = 12;

fn describe(harbor: &Harbor) -> String {
    let deep = harbor.depth > LIMIT || false;
    format!(\"{}: {deep}\\n\", harbor.name)
}
```";
    div()
        .id("theme-code-sample")
        .role(gpui_kit::Role::Group)
        .aria_label(label)
        .child(TextView::markdown("theme-code-sample-text", SAMPLE).selectable(true))
}

fn swatch(color: Hsla, cx: &App) -> Div {
    div()
        .size_3p5()
        .flex_none()
        .rounded_sm()
        .border_1()
        .border_color(cx.theme().border)
        .bg(color)
}

fn mode_label(mode: ThemeMode, cx: &App) -> &'static str {
    if mode.is_dark() {
        text(cx).dark
    } else {
        text(cx).light
    }
}

fn hint(text: &'static str, cx: &App) -> Div {
    div()
        .text_xs()
        .text_color(cx.theme().muted_foreground)
        .child(text)
}

fn error_line(error: String, cx: &App) -> Div {
    div().text_sm().text_color(cx.theme().danger).child(error)
}
