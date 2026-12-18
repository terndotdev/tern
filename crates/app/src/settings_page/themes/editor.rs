use gpui_kit::component::ThemeMode;
use gpui_kit::component::color_picker::{ColorPickerEvent, ColorPickerState};
use gpui_kit::component::input::{InputEvent, InputState, TextareaState};
use gpui_kit::*;
use tern_ui::theme::custom::{Color, CustomTheme, Error, Namespace, Palette, Role};

use super::{ThemesView, text};

#[derive(Clone, Copy, Default, PartialEq, Eq)]
pub(super) enum Group {
    #[default]
    Essentials,
    Interface,
    Chat,
    Terminal,
    Code,
    Syntax,
}

impl Group {
    pub const ALL: [Self; 6] = [
        Self::Essentials,
        Self::Interface,
        Self::Chat,
        Self::Terminal,
        Self::Code,
        Self::Syntax,
    ];

    pub fn includes(self, role: Role) -> bool {
        let namespace = role.namespace();
        match self {
            Self::Essentials => ESSENTIALS.contains(&role.token().as_str()),
            Self::Interface => namespace == Namespace::Ui && !Self::Essentials.includes(role),
            Self::Chat => namespace == Namespace::Surface,
            Self::Terminal => namespace == Namespace::Terminal,
            Self::Code => namespace == Namespace::Editor,
            Self::Syntax => namespace == Namespace::Syntax,
        }
    }
}

pub(super) const ESSENTIALS: &[&str] = &[
    "ui.background",
    "ui.foreground",
    "ui.primary.background",
    "ui.primary.foreground",
    "ui.muted.foreground",
    "ui.sidebar.background",
    "ui.sidebar.foreground",
    "ui.border",
    "ui.link",
    "surface.message",
];

pub(super) struct ColorControl {
    pub role: Role,
    pub picker: Entity<ColorPickerState>,
    pub hex: Entity<InputState>,
    _changes: [Subscription; 2],
}

pub(super) struct Draft {
    pub theme: CustomTheme,
    pub original: Option<CustomTheme>,
    pub mode: ThemeMode,
    pub name: Entity<InputState>,
    pub group: Group,
    pub color: Option<ColorControl>,
    pub advanced: Option<(Entity<TextareaState>, Subscription)>,
    pub error: Option<Error>,
    _name_change: Subscription,
}

impl Draft {
    pub fn new(
        mut theme: CustomTheme,
        original: Option<CustomTheme>,
        mode: ThemeMode,
        window: &mut Window,
        cx: &mut Context<ThemesView>,
    ) -> Self {
        if theme.palette(mode).is_none() {
            theme.set_palette(mode, Palette::default());
        }
        let name = cx.new(|cx| InputState::new(window, cx).default_value(theme.name.clone()));
        let change = cx.subscribe(&name, |view, _, event, cx| {
            if matches!(event, InputEvent::Change) {
                view.error = None;
                cx.notify();
            }
        });
        Self {
            theme,
            original,
            mode,
            name,
            group: Group::default(),
            color: None,
            advanced: None,
            error: None,
            _name_change: change,
        }
    }

    pub fn palette(&self) -> &Palette {
        #[expect(
            clippy::expect_used,
            reason = "new and edit_mode insert the selected palette before setting mode and palettes cannot be removed"
        )]
        let palette = self
            .theme
            .palette(self.mode)
            .expect("the draft has the edited palette");
        palette
    }
}

impl ThemesView {
    pub(super) fn edit_mode(&mut self, mode: ThemeMode, cx: &mut Context<Self>) {
        let Some(draft) = self.draft() else { return };
        if draft.theme.palette(mode).is_none() {
            draft.theme.set_palette(mode, Palette::default());
        }
        draft.mode = mode;
        draft.color = None;
        draft.advanced = None;
        draft.error = None;
        self.preview(cx);
        cx.notify();
    }

    pub(super) fn edit_group(&mut self, group: Group, cx: &mut Context<Self>) {
        if let Some(draft) = self.draft() {
            draft.group = group;
            draft.color = None;
            draft.advanced = None;
            draft.error = None;
            cx.notify();
        }
    }

    pub(super) fn edit_role(&mut self, role: Role, window: &mut Window, cx: &mut Context<Self>) {
        let Some(draft) = self.draft() else { return };
        let color = draft.palette().color(role, draft.mode);
        let picker = cx.new(|cx| ColorPickerState::new(window, cx).default_value(color.to_hsla()));
        let hex = cx.new(|cx| InputState::new(window, cx).default_value(color.hex()));
        let pick = cx.subscribe_in(&picker, window, move |this, _, event, window, cx| {
            if let ColorPickerEvent::Change(Some(value)) = event {
                let color = Color::from_hsla(*value);
                this.change_color(role, Some(color), cx);
                if let Some(control) = this.draft().and_then(|draft| draft.color.as_mut()) {
                    control
                        .hex
                        .update(cx, |hex, cx| hex.set_value(color.hex(), window, cx));
                }
            }
        });
        let typing = cx.subscribe_in(&hex, window, move |this, input, event, window, cx| {
            if matches!(event, InputEvent::Change) {
                let value = Color::parse(input.read(cx).value().as_str());
                this.change_color(role, value, cx);
                if let Some((color, control)) =
                    value.zip(this.draft().and_then(|draft| draft.color.as_mut()))
                {
                    control.picker.update(cx, |picker, cx| {
                        picker.set_value(color.to_hsla(), window, cx)
                    });
                }
            }
        });
        hex.update(cx, |hex, cx| {
            hex.focus(window, cx);
            hex.select_all(window, cx);
        });
        draft.error = None;
        draft.color = Some(ColorControl {
            role,
            picker,
            hex,
            _changes: [pick, typing],
        });
        cx.notify();
    }

    fn change_color(&mut self, role: Role, color: Option<Color>, cx: &mut Context<Self>) {
        let Some(draft) = self.draft() else { return };
        let mut palette = draft.palette().clone();
        let result = color
            .ok_or_else(|| Error::Color(role.token()))
            .and_then(|color| palette.set(role, color));
        draft.error = result.err();
        if draft.error.is_none() {
            draft.theme.set_palette(draft.mode, palette);
            self.preview(cx);
        }
        cx.notify();
    }

    pub(super) fn reset_role(&mut self, role: Role, window: &mut Window, cx: &mut Context<Self>) {
        let Some(draft) = self.draft() else { return };
        let mut palette = draft.palette().clone();
        palette.reset(role);
        draft.theme.set_palette(draft.mode, palette);
        self.edit_role(role, window, cx);
        self.preview(cx);
    }

    pub(super) fn edit_declarations(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(draft) = self.draft() else { return };
        let value = draft.palette().declarations();
        let input = cx.new(|cx| {
            TextareaState::new(window, cx)
                .rows(8)
                .soft_wrap(false)
                .placeholder(text(cx).css_example)
                .default_value(value)
        });
        let editing = cx.subscribe(&input, |this, state, event, cx| {
            if matches!(event, InputEvent::Change) {
                let Some(draft) = this.draft() else { return };
                match Palette::from_declarations(state.read(cx).value().as_str()) {
                    Ok(palette) => {
                        draft.error = None;
                        draft.theme.set_palette(draft.mode, palette);
                        this.preview(cx);
                    }
                    Err(error) => draft.error = Some(error),
                }
                cx.notify();
            }
        });
        draft.advanced = Some((input, editing));
        draft.color = None;
        draft.error = None;
        cx.notify();
    }
}
