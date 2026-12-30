//! The settings of the conversation and of the files beside it: how wide it
//! grows, whether its Mermaid code draws as diagrams, where the files it
//! names open, whether a file edited in the panel saves on its own, and whether
//! a minimap shows beside its code. The settings page shows them in the
//! sections they belong to.

use gpui_kit::component::switch::Switch;
use gpui_kit::*;
use tern_conversation::file_links::{OpenHtmlWith, OpenWith};
use tern_conversation::width::ChatWidth;
use tern_ui::look;

use crate::text::t;

/// One setting.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Item {
    ChatWidth,
    MessageRail,
    ChatDiagrams,
    OpenFiles,
    /// Where the HTML files among them open.
    OpenHtmlFiles,
    /// Whether a file edited in the panel saves on its own.
    AutoSave,
    /// Whether a minimap shows beside a file's code.
    Minimap,
}

/// The settings as they are, and how to save a change to each.
pub struct Settings {
    pub chat_width: ChatWidth,
    pub show_message_rail: bool,
    pub chat_diagrams: bool,
    pub open_files_with: OpenWith,
    pub open_html_files_with: OpenHtmlWith,
    pub auto_save: bool,
    pub minimap: bool,
    pub save_chat_width: fn(ChatWidth, &mut App),
    pub save_message_rail: fn(bool, &mut App),
    pub save_chat_diagrams: fn(bool, &mut App),
    pub save_open_files_with: fn(OpenWith, &mut App),
    pub save_open_html_files_with: fn(OpenHtmlWith, &mut App),
    pub save_auto_save: fn(bool, &mut App),
    pub save_minimap: fn(bool, &mut App),
}

impl Item {
    /// A label, what the setting does, and words it is also found by.
    pub fn texts(self, cx: &App) -> [&'static str; 3] {
        let t = t(cx);
        match self {
            Item::ChatWidth => [
                t.setting_chat_width,
                t.setting_chat_width_help,
                t.setting_chat_width_keywords,
            ],
            Item::MessageRail => [
                t.setting_message_rail,
                t.setting_message_rail_help,
                t.setting_message_rail_keywords,
            ],
            Item::ChatDiagrams => [
                t.setting_chat_diagrams,
                t.setting_chat_diagrams_help,
                t.setting_chat_diagrams_keywords,
            ],
            Item::OpenFiles => [
                t.setting_open_files,
                t.setting_open_files_help,
                t.setting_open_files_keywords,
            ],
            Item::OpenHtmlFiles => [
                t.setting_open_html_files,
                t.setting_open_html_files_help,
                t.setting_open_html_files_keywords,
            ],
            Item::AutoSave => [
                t.setting_auto_save,
                t.setting_auto_save_help,
                t.setting_auto_save_keywords,
            ],
            Item::Minimap => [
                t.minimap,
                t.setting_minimap_help,
                t.setting_minimap_keywords,
            ],
        }
    }
}

/// `item`'s row.
pub fn row(item: Item, settings: &Settings, cx: &App) -> AnyElement {
    let t = t(cx);
    let [label, help, _] = item.texts(cx);
    let switch = |id: &'static str, on: bool, save: fn(bool, &mut App)| {
        Switch::new(id)
            .checked(on)
            .on_change(move |on, _, cx| save(*on, cx))
            .into_any_element()
    };
    let control = match item {
        Item::ChatWidth => look::choices(
            "chat-width",
            ChatWidth::ALL.map(|width| {
                let label = match width {
                    ChatWidth::Comfortable => t.chat_width_comfortable,
                    ChatWidth::Wide => t.chat_width_wide,
                    ChatWidth::Full => t.chat_width_full,
                };
                (width, label)
            }),
            settings.chat_width,
            settings.save_chat_width,
            cx,
        ),
        Item::MessageRail => switch(
            "show-message-rail",
            settings.show_message_rail,
            settings.save_message_rail,
        ),
        Item::ChatDiagrams => switch(
            "chat-mermaid-diagrams",
            settings.chat_diagrams,
            settings.save_chat_diagrams,
        ),
        Item::OpenFiles => look::picker(
            "open-files",
            OpenWith::ALL
                .map(|place| {
                    let label = match place {
                        OpenWith::Tern => t.open_files_in_tern,
                        OpenWith::DefaultApp => t.open_files_with_their_app,
                        OpenWith::Finder => t.open_files_in_finder,
                        OpenWith::Browser => t.open_files_in_browser,
                    };
                    (place, label.into())
                })
                .to_vec(),
            settings.open_files_with,
            settings.save_open_files_with,
        ),
        Item::OpenHtmlFiles => look::picker(
            "open-html-files",
            OpenHtmlWith::ALL
                .map(|place| {
                    let label = match place {
                        OpenHtmlWith::Tern => t.open_files_in_tern,
                        OpenHtmlWith::Browser => t.open_files_in_default_browser,
                    };
                    (place, label.into())
                })
                .to_vec(),
            settings.open_html_files_with,
            settings.save_open_html_files_with,
        ),
        Item::AutoSave => switch("auto-save", settings.auto_save, settings.save_auto_save),
        Item::Minimap => switch("minimap", settings.minimap, settings.save_minimap),
    };
    look::setting_row(label, Some(look::with_code(help, cx)), control, cx)
}
