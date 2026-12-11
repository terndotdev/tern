use gpui_kit::component::button::{Button, ButtonVariants as _};
use gpui_kit::component::color_picker::ColorPicker;
use gpui_kit::component::input::{Input, Textarea};
use gpui_kit::component::{
    ActiveTheme as _, Disableable as _, Icon, Selectable as _, Sizable as _, StyledExt as _,
    ThemeMode, h_flex, v_flex,
};
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;
use tern_ui::look::Lucide;
use tern_ui::theme::custom::{CustomTheme, MODES, Palette, Role, import_theme, role, roles};

use super::editor::{Draft, ESSENTIALS, Group};
use super::{Error, Panel, ThemesView, prefs, text, themes};

impl Render for ThemesView {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let panel = match &self.panel {
            Panel::Library => self.library(cx),
            Panel::Import(input) => self.import_panel(input, cx),
            Panel::Edit(draft) => self.editor(draft, cx),
            Panel::Delete(theme) => self.delete_panel(theme, cx),
        };
        v_flex()
            .w_full()
            .gap_3()
            .py_3()
            .children(
                self.error
                    .as_ref()
                    .map(|error| error_line(text::error(error, cx), cx)),
            )
            .child(panel)
    }
}

impl ThemesView {
    fn library(&self, cx: &mut Context<Self>) -> Div {
        let t = text(cx);
        let library = prefs::get(cx).themes;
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
            .children(MODES.map(|mode| {
                let selected = library.selected(mode);
                let builtin_name = match mode {
                    ThemeMode::Light => "tern Light",
                    ThemeMode::Dark => "tern Dark",
                };
                v_flex()
                    .gap_1()
                    .child(
                        div()
                            .pb_1()
                            .text_sm()
                            .font_semibold()
                            .child(mode_label(mode, cx)),
                    )
                    .child(self.theme_row(
                        mode,
                        builtin_name,
                        &Palette::default(),
                        None,
                        selected.is_none(),
                        cx,
                    ))
                    .children(library.themes().filter_map(|theme| {
                        Some(self.theme_row(
                            mode,
                            &theme.name,
                            theme.palette(mode)?,
                            Some(theme),
                            selected == Some(theme),
                            cx,
                        ))
                    }))
            }))
    }

    fn theme_row(
        &self,
        mode: ThemeMode,
        name: &str,
        palette: &Palette,
        custom: Option<&CustomTheme>,
        selected: bool,
        cx: &mut Context<Self>,
    ) -> Div {
        let t = text(cx);
        let custom_name = custom.map(|theme| theme.name.clone());
        let id = |action| SharedString::from(format!("theme-{}-{name}-{action}", mode.name()));
        h_flex()
            .gap_3()
            .min_h(px(48.))
            .rounded(cx.theme().radius)
            .border_1()
            .border_color(cx.theme().border)
            .px_3()
            .child(
                h_flex().gap_1().flex_none().children(
                    [
                        "background",
                        "primary.background",
                        "sidebar.background",
                        "foreground",
                    ]
                    .into_iter()
                    .filter_map(role)
                    .map(|role| swatch(palette.color(role, mode).to_hsla(), cx)),
                ),
            )
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .truncate()
                    .text_sm()
                    .font_medium()
                    .child(name.to_owned()),
            )
            .when(custom.is_none(), |row| row.child(hint(t.built_in, cx)))
            .child(
                action(id("use"), if selected { t.selected } else { t.use_theme })
                    .outline()
                    .selected(selected)
                    .disabled(selected)
                    .on_click(cx.listener(move |this, _, _, cx| {
                        let result =
                            themes::select(mode, custom_name.as_deref(), cx).map_err(Error::from);
                        this.finish(result, cx);
                    })),
            )
            .when_some(custom.cloned(), |row, custom| {
                let deleting = custom.clone();
                row.child(action(id("edit"), t.edit).ghost().on_click(cx.listener(
                    move |this, _, window, cx| {
                        this.open_editor(custom.clone(), Some(custom.clone()), mode, window, cx);
                    },
                )))
                .child(action(id("delete"), t.delete).ghost().on_click(cx.listener(
                    move |this, _, _, cx| {
                        this.error = None;
                        this.panel = Panel::Delete(deleting.clone());
                        cx.notify();
                    },
                )))
            })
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
                v_flex().children(
                    roles
                        .into_iter()
                        .map(|role| self.color_row(draft, role, cx)),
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

    fn delete_panel(&self, theme: &CustomTheme, cx: &mut Context<Self>) -> Div {
        let t = text(cx);
        let deleting = theme.clone();
        v_flex()
            .gap_3()
            .child(
                h_flex()
                    .gap_2()
                    .child(Icon::new(Lucide::Trash).size_4())
                    .child(div().text_sm().font_semibold().child(theme.name.clone())),
            )
            .child(hint(t.delete_help, cx))
            .child(
                h_flex().gap_2().child(self.cancel_button(cx)).child(
                    action("confirm-delete-theme", t.delete)
                        .danger()
                        .on_click(cx.listener(move |this, _, _, cx| {
                            let result = themes::delete(&deleting, cx).map_err(Error::from);
                            this.finish(result, cx);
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
