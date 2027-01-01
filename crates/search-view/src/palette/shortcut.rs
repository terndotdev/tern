//! Shortcut hints in command rows and the file picker footer.

#[cfg(target_os = "linux")]
use gpui_kit::component::ActiveTheme as _;
use gpui_kit::component::kbd::Kbd;
use gpui_kit::*;

#[derive(Clone, IntoElement)]
pub(super) struct Shortcut(pub(super) Keystroke);

impl Shortcut {
    pub(super) fn from_binding(binding: KeyBinding) -> Option<Self> {
        let key = binding.keystrokes().first()?;
        Some(Self(Keystroke {
            modifiers: *key.modifiers(),
            key: key.key().into(),
            key_char: None,
        }))
    }

    #[cfg(target_os = "linux")]
    fn linux_label(&self) -> Option<String> {
        // Kbd calls Super "Win" and omits Fn. Keep its normal rendering
        // for every binding it already shows as Settings does.
        let modifiers = self.0.modifiers;
        (modifiers.platform || modifiers.function)
            .then(|| tern_ui::shortcut::named_label(modifiers, &self.0.key))
    }
}

impl RenderOnce for Shortcut {
    fn render(self, _: &mut Window, _cx: &mut App) -> impl IntoElement {
        #[cfg(target_os = "linux")]
        if let Some(label) = self.linux_label() {
            let theme = _cx.theme();
            return div()
                .text_color(theme.muted_foreground)
                .bg(theme.tokens.muted)
                .py_0p5()
                .px_1()
                .min_w_5()
                .text_center()
                .rounded(theme.radius.half())
                .line_height(relative(1.))
                .text_xs()
                .whitespace_normal()
                .flex_shrink_0()
                .child(label)
                .into_any_element();
        }
        Kbd::new(self.0).into_any_element()
    }
}

// Not on macOS, Windows: tern names the keys of a shortcut itself on Linux alone.
#[cfg(all(test, target_os = "linux"))]
mod tests {
    use super::Shortcut;
    use crate::{RevealPickedFile, ToggleFilePicker};
    use gpui_kit::KeyBinding;

    fn label(binding: KeyBinding) -> Option<String> {
        Shortcut::from_binding(binding)?.linux_label()
    }

    #[test]
    fn saved_platform_keys_match_settings_in_both_pickers() {
        let command = KeyBinding::new("cmd-p", ToggleFilePicker, None);
        let reveal = KeyBinding::new(
            "alt-shift-cmd-enter",
            RevealPickedFile,
            Some(crate::palette::FILE_PICKER_CONTEXT),
        );
        assert_eq!(label(command).as_deref(), Some("Super+P"));
        assert_eq!(label(reveal).as_deref(), Some("Alt+Shift+Super+Enter"));
    }

    #[test]
    fn fn_is_visible_and_ordinary_ctrl_keys_keep_the_standard_chip() {
        let modified = KeyBinding::new("ctrl-fn-p", ToggleFilePicker, None);
        assert_eq!(label(modified).as_deref(), Some("Ctrl+Fn+P"));
        assert_eq!(
            label(KeyBinding::new("ctrl-p", ToggleFilePicker, None)),
            None
        );
    }
}
