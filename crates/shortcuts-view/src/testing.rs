//! A handful of commands with the shortcuts the user changed kept in
//! memory, for tests and examples that run with no settings file behind
//! them. Behind the `testing` feature.

use crate::keybindings::{Command, Group, Keys, Overrides};
use gpui_kit::{App, Context, Global, Subscription};
use tern_l10n::Locale;

use crate::{Host, ShortcutsView};

/// A command of [`COMMANDS`], with its group and its name in each language.
struct Fake {
    command: Command,
    group: Group,
    english: &'static str,
    korean: &'static str,
}

/// Commands from each group, as the app lists them. Clear terminal shares
/// its default with the command palette, which the terminal keeps over it.
static COMMANDS: [Fake; 8] = [
    fake(
        Group::General,
        "settings.open",
        Some("cmd-,"),
        "Settings…",
        "설정…",
    ),
    fake(
        Group::General,
        "commandPalette.toggle",
        Some("cmd-k"),
        "Command Palette",
        "명령 팔레트",
    ),
    fake(
        Group::Threads,
        "chat.new",
        Some("cmd-n"),
        "New Thread",
        "새 스레드",
    ),
    fake(
        Group::Threads,
        "thread.archive",
        None,
        "Archive Thread",
        "스레드 보관",
    ),
    fake(
        Group::Composer,
        "composer.mode",
        Some("shift-tab"),
        "Switch Mode",
        "모드 전환",
    ),
    fake(
        Group::View,
        "sidebar.toggle",
        Some("cmd-b"),
        "Toggle Sidebar",
        "사이드바 보기",
    ),
    fake(
        Group::Terminal,
        "terminal.toggle",
        Some("cmd-j"),
        "Toggle Terminal",
        "터미널 보기",
    ),
    Fake {
        command: Command {
            id: "terminal.clear",
            default: Some("cmd-k"),
            // The terminal's, which keeps its own keys.
            context: Some(crate::keybindings::KEEPS_ITS_KEYS[0]),
        },
        group: Group::Terminal,
        english: "Clear Terminal",
        korean: "터미널 지우기",
    },
];

const fn fake(
    group: Group,
    id: &'static str,
    default: Option<&'static str>,
    english: &'static str,
    korean: &'static str,
) -> Fake {
    Fake {
        command: Command {
            id,
            default,
            context: None,
        },
        group,
        english,
        korean,
    }
}

/// The commands of [`COMMANDS`], in its order.
fn commands() -> &'static [Command] {
    static LIST: std::sync::LazyLock<Vec<Command>> =
        std::sync::LazyLock::new(|| COMMANDS.iter().map(|fake| fake.command).collect());
    &LIST
}

/// The shortcuts the user changed, kept in memory.
#[derive(Default)]
struct Changes(Overrides);

impl Global for Changes {}

/// The section's way to the commands of [`COMMANDS`], with the user's
/// changes kept in memory until the app quits. Nothing is bound: the
/// section only lists the shortcuts.
pub struct FakeHost;

impl FakeHost {
    /// Keeps `overrides` as the shortcuts the user changed.
    pub fn install(overrides: Overrides, cx: &mut App) {
        cx.set_global(Changes(overrides));
    }
}

/// Command Palette moved to ⇧⌘P, as a user would change it.
pub fn overrides() -> Overrides {
    let mut overrides = Overrides::default();
    let keys = Keys::parse("cmd-shift-p");
    // Free in the fake's commands, so the change always takes.
    let _ = overrides.assign(commands(), "commandPalette.toggle", keys, false);
    overrides
}

impl Host for FakeHost {
    fn commands(&self) -> &'static [Command] {
        commands()
    }

    fn group(&self, index: usize) -> Group {
        COMMANDS[index].group
    }

    fn group_title(&self, group: Group, locale: Locale) -> &'static str {
        let (english, korean) = match group {
            Group::General => ("General", "일반"),
            Group::Threads => ("Threads", "스레드"),
            Group::Composer => ("Composer", "입력창"),
            Group::View => ("View", "보기"),
            Group::Terminal => ("Terminal", "터미널"),
        };
        tern_l10n::pick(locale, english, korean)
    }

    fn label(&self, index: usize, locale: Locale) -> String {
        let fake = &COMMANDS[index];
        let label = tern_l10n::pick(locale, fake.english, fake.korean);
        label.strip_suffix('…').unwrap_or(label).to_owned()
    }

    fn overrides(&self, cx: &App) -> Overrides {
        cx.try_global::<Changes>()
            .map(|changes| changes.0.clone())
            .unwrap_or_default()
    }

    fn set(&self, overrides: Overrides, cx: &mut App) {
        cx.set_global(Changes(overrides));
    }

    fn observe(&self, cx: &mut Context<ShortcutsView>) -> Subscription {
        cx.observe_global::<Changes>(|_, cx| cx.notify())
    }
}
