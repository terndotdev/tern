//! The composer's settings: whether a new line goes on with a Markdown list,
//! whether the server suggests the next prompt, whether the `/` menu lists
//! skills, and what a message sent while a run goes does. The settings page
//! shows them in the sections they belong to.

use gpui_kit::component::switch::Switch;
use gpui_kit::component::*;
use gpui_kit::*;
use tern_composer::dispatch::FollowUp;
use tern_ui::{Sends, look};

use crate::text::t;

/// One setting.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Item {
    ContinueMarkdownLists,
    Suggestions,
    SkillsInSlashMenu,
    FollowUp,
}

/// The settings as they are, and how to save a change to each.
pub struct Settings {
    pub continue_markdown_lists: bool,
    /// The server's setting: unknown until it sends its settings, and shown
    /// changed once the server confirms it.
    pub suggestions: Option<bool>,
    pub skills_in_slash_menu: bool,
    pub follow_up: FollowUp,
    /// The keys that send a message the other way.
    pub follow_up_shortcut: Option<String>,
    pub save_continue_markdown_lists: fn(bool, &mut App),
    pub save_suggestions: Sends<bool>,
    pub save_skills_in_slash_menu: fn(bool, &mut App),
    pub save_follow_up: fn(FollowUp, &mut App),
}

impl Item {
    /// A label, what the setting does, and words it is also found by.
    pub fn texts(self, cx: &App) -> [&'static str; 3] {
        let t = t(cx);
        match self {
            Item::ContinueMarkdownLists => [
                t.setting_continue_markdown_lists,
                t.setting_continue_markdown_lists_help,
                t.setting_continue_markdown_lists_keywords,
            ],
            Item::Suggestions => [
                t.setting_suggestions,
                t.setting_suggestions_help,
                t.setting_suggestions_keywords,
            ],
            Item::SkillsInSlashMenu => [
                t.setting_skills_in_slash_menu,
                t.setting_skills_in_slash_menu_help,
                t.setting_skills_in_slash_menu_keywords,
            ],
            Item::FollowUp => [
                t.setting_follow_up,
                t.setting_follow_up_help,
                t.setting_follow_up_keywords,
            ],
        }
    }
}

/// What the follow-up setting does, with the `shortcut` that sends a message
/// the other way, when it has one.
pub fn follow_up_help(shortcut: Option<&str>, cx: &App) -> Option<String> {
    let t = t(cx);
    let shortcut = (t.setting_follow_up_shortcut_help)(shortcut?);
    Some(format!("{} {shortcut}", t.setting_follow_up_help))
}

fn switch(id: &'static str, on: bool, save: impl Fn(bool, &mut App) + 'static) -> Switch {
    Switch::new(id)
        .checked(on)
        .on_change(move |on, _, cx| save(*on, cx))
}

/// `item`'s row.
pub fn row(item: Item, settings: &Settings, cx: &App) -> AnyElement {
    let t = t(cx);
    let [label, help, _] = item.texts(cx);
    let mut help = look::with_code(help, cx);
    let control = match item {
        Item::ContinueMarkdownLists => switch(
            "continue-markdown-lists",
            settings.continue_markdown_lists,
            settings.save_continue_markdown_lists,
        )
        .into_any_element(),
        Item::Suggestions => {
            let on = settings.suggestions;
            if on.is_none() {
                help = look::with_code(t.setting_suggestions_unknown, cx);
            }
            let save = settings.save_suggestions.clone();
            switch("suggestions", on == Some(true), move |on, cx| {
                save.send(on, cx);
            })
            .disabled(on.is_none())
            .into_any_element()
        }
        Item::SkillsInSlashMenu => switch(
            "skills-in-slash-menu",
            settings.skills_in_slash_menu,
            settings.save_skills_in_slash_menu,
        )
        .into_any_element(),
        Item::FollowUp => {
            if let Some(text) = follow_up_help(settings.follow_up_shortcut.as_deref(), cx) {
                // The shortcut can contain a literal backtick.
                help = StyledText::new(text);
            }
            look::choices(
                "follow-up",
                FollowUp::ALL.map(|choice| {
                    let label = match choice {
                        FollowUp::Queue => t.follow_up_queue,
                        FollowUp::Steer => t.follow_up_steer,
                    };
                    (choice, label)
                }),
                settings.follow_up,
                settings.save_follow_up,
                cx,
            )
        }
    };
    look::setting_row(label, Some(help), control, cx)
}
