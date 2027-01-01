//! The language a simulator types in, set outright to the computer's.
//!
//! Apple documents none of this. It was read from UIKit and tried with Xcode
//! 27.3 on iOS 18.6, 26.5 and 27.3. When an iOS or an Xcode to come changes it,
//! the simulator goes on typing in the language picked in it.
//!
//! - Every app types with the keyboard `KeyboardLastUsed` of
//!   `com.apple.keyboard.preferences` names, once it hears [`CHANGED`]. iOS
//!   writes the same key each time the user switches keyboards, so nothing is
//!   added to the simulator's settings. The `simctl keyboard` command does add:
//!   the keyboard when iOS has none for the language, and the language to the
//!   ones the user prefers.
//! - An app keeps the key layout it read at its first key, so one that was open
//!   would go on typing `ㅗㄷㅣㅣㅐ` for "hello". UIKit reads it again only when the
//!   type of the hardware keyboard changed, which is a byte in the state of
//!   [`ATTACHED`]. UIKit does nothing else with the type, so any other one does.
//!
//! [`helper`] does it in about two tenths of a second where it can. What is here
//! starts programs every Mac with Xcode has, which takes about a second.
//!
//! An app that switched less than about half a second ago passes over the next
//! change. The helper is fast enough to run into that, so it tells the apps twice.
//! What is here is not.
//!
//! The keys that switch languages are no way to set one: Control-Space and Caps
//! Lock only move to another keyboard, which can be the emoji one.

mod helper;

use serde_json::json;

use super::Simulator;
use crate::host::{HostResult, operation};

pub(crate) use helper::LanguageHelpers;

const KEYBOARDS: &str = "com.apple.keyboard.preferences";
const CHANGED: &str = "AppleKeyboardsPreferencesChangedNotification";
/// Its state holds whether a hardware keyboard is connected in its lowest byte,
/// and the keyboard's type in its third.
const ATTACHED: &str = "GSEventHardwareKeyboardAttached";
const TYPE_SHIFT: u32 = 16;
/// How long an open app gets to switch keyboards before it reads the key layout
/// again, in milliseconds. One that read it too early would keep the layout of
/// the language before. 50 was enough on an idle Mac.
const SWITCHING: &str = "150";

/// Whether `value` is a language as BCP 47 writes it, such as `ko` or `zh-Hans`.
/// It ends up in a file's name on the simulator's Mac, so nothing else passes.
pub(crate) fn is_language(value: &str) -> bool {
    value.len() <= 35
        && value
            .split('-')
            .all(|part| !part.is_empty() && part.bytes().all(|byte| byte.is_ascii_alphanumeric()))
}

/// What is known of a simulator's keyboards between changes of its language, so
/// that a change takes two steps in place of three. The user's keys wait for it.
/// It is read again each time tern asks for the same language once more.
#[derive(Debug, Default)]
pub struct Keyboards {
    /// The simulator's keyboards, in its order, as last read. A name holds the
    /// layouts once they are known.
    listed: Vec<String>,
    /// The language tern set last.
    language: Option<String>,
}

impl Simulator<'_> {
    /// Has iOS type in `language`. It stays as it is when it does already, or
    /// has no keyboard for the language.
    pub async fn set_keyboard_language(
        &self,
        language: &str,
        known: &mut Keyboards,
    ) -> HostResult<()> {
        // Asked again for the language it was set to, iOS may still type in it,
        // or the user may have switched it in iOS.
        let again = known.language.replace(language.to_owned()).as_deref() == Some(language);
        let whole = known
            .listed
            .iter()
            .find(|keyboard| speaks(keyboard, language) && keyboard.contains("hw="));
        if !again && let Some(keyboard) = whole {
            // The user can have removed it since. Then iOS switches to its first
            // keyboard, and adds none. Looking first would take as long as a step.
            let state = self.write(keyboard).await?;
            return self.switch(state).await;
        }
        let used = ["read", KEYBOARDS];
        let (used, listed) = tokio::join!(self.defaults(&used), self.listed());
        // A simulator nobody has typed in has none yet.
        let used = used.unwrap_or_default();
        known.listed = listed?;
        for keyboard in &mut known.listed {
            // Once it was used, iOS keeps its whole name.
            if let Some(whole) = whole_name(values(&used, keyboard)) {
                *keyboard = whole.to_owned();
            }
        }
        let last = values(&used, "KeyboardLastUsed").next();
        if last.is_some_and(|last| speaks(last, language)) {
            return Ok(());
        }
        let Some(keyboard) = known.listed.iter_mut().find(|it| speaks(it, language)) else {
            return Ok(());
        };
        if !keyboard.contains("hw=") {
            *keyboard = self.with_layouts(keyboard, None).await?;
        }
        let state = self.write(keyboard).await?;
        self.switch(state).await
    }

    /// The keyboards iOS switches between, in its order.
    async fn listed(&self) -> HostResult<Vec<String>> {
        let (changed, defaults) = tokio::join!(
            self.defaults(&["read", "-g", "AppleKeyboards"]),
            // What iOS starts with in the simulator's region. It has no
            // `AppleKeyboards` until the user changes the list.
            self.defaults(&["read", "-g", "ApplePasscodeKeyboards"]),
        );
        Ok(strings(&changed.or(defaults)?).map(str::to_owned).collect())
    }

    /// Writes down that `keyboard` was used last, which no app hears of yet, and
    /// gives the state of the hardware keyboard.
    async fn write(&self, keyboard: &str) -> HostResult<u64> {
        let write = ["write", KEYBOARDS, "KeyboardLastUsed", "-string", keyboard];
        // The state is read right before the step that writes it back.
        let (written, state) = tokio::join!(
            self.defaults(&write),
            self.simctl("notify_get_state", &[ATTACHED], OPERATION),
        );
        written?;
        state?.trim().parse().map_err(|_| unreadable())
    }

    /// Has the open apps switch to the keyboard used last, and then read its
    /// key layout.
    async fn switch(&self, state: u64) -> HostResult<()> {
        let state = with_another_type(state).to_string();
        self.in_simulator(&[
            "notifyutil",
            "-z",
            SWITCHING,
            "-p",
            CHANGED,
            "-s",
            ATTACHED,
            &state,
        ])
        .await?;
        Ok(())
    }

    /// `keyboard` with the layouts iOS wants in its name, as in
    /// `en_US@sw=QWERTY;hw=Automatic`. A list nobody changed names some without.
    /// `root` is the folder of its iOS, when known.
    async fn with_layouts(&self, keyboard: &str, root: Option<&str>) -> HostResult<String> {
        if keyboard.contains("sw=") {
            return Ok(format!("{keyboard};hw=Automatic"));
        }
        let root = match root {
            Some(root) => root.to_owned(),
            None => {
                self.simctl("getenv", &["SIMULATOR_ROOT"], OPERATION)
                    .await?
            }
        };
        let language = keyboard.split(['_', '-']).next().unwrap_or(keyboard);
        // The first layout is the one iOS gives a keyboard it starts with.
        let layout = self
            .run(
                "plutil",
                &[
                    "-extract",
                    &format!("UIKeyboardSupportedInputModes.{keyboard}.SWLayouts.0"),
                    "raw",
                    &format!(
                        "{}/System/Library/TextInput/TextInput_{language}.bundle/InputMode_{language}.plist",
                        root.trim()
                    ),
                ],
                None,
                OPERATION,
            )
            .await?;
        Ok(format!("{keyboard}@sw={};hw=Automatic", layout.trim()))
    }

    async fn defaults(&self, args: &[&str]) -> HostResult<String> {
        let mut full = vec!["defaults"];
        full.extend_from_slice(args);
        self.in_simulator(&full).await
    }

    /// Runs a tool that comes with every iOS runtime, inside the simulator.
    async fn in_simulator(&self, command: &[&str]) -> HostResult<String> {
        self.simctl("spawn", command, OPERATION).await
    }
}

const OPERATION: &str = "keyboard language";

fn unreadable() -> serde_json::Value {
    operation(
        OPERATION,
        "unreadable",
        json!("The iOS Simulator's keyboard could not be read."),
    )
}

/// The strings of an array as `defaults` prints it, one to a line:
///
/// ```text
/// (
///     "ko_KR@sw=Korean;hw=Automatic",
///     emoji
/// )
/// ```
fn strings(printed: &str) -> impl Iterator<Item = &str> {
    printed
        .lines()
        .map(|line| unquoted(line.trim().trim_end_matches(',')))
        .filter(|line| !matches!(*line, "" | "(" | ")"))
}

/// The values of `key` in a dictionary as `defaults` prints it, and in the ones
/// inside it: `    "en_US" = "en_US@sw=QWERTY;hw=Automatic";`
fn values<'a>(printed: &'a str, key: &str) -> impl Iterator<Item = &'a str> {
    printed.lines().filter_map(move |line| {
        let (name, value) = line.trim().split_once(" = ")?;
        (unquoted(name) == key).then(|| unquoted(value.trim_end_matches(';')))
    })
}

/// The name with its layouts among what iOS keeps for a keyboard. Besides
/// `KeyboardLastUsedForLanguage`, other dictionaries have the same keys, as the one
/// of dictation.
fn whole_name<'a>(mut kept: impl Iterator<Item = &'a str>) -> Option<&'a str> {
    kept.find(|name| name.contains("hw="))
}

fn unquoted(text: &str) -> &str {
    text.strip_prefix('"')
        .and_then(|text| text.strip_suffix('"'))
        .unwrap_or(text)
}

/// Whether an iOS keyboard, such as `ko_KR@sw=Korean;hw=Automatic` or
/// `zh_Hans-Pinyin@sw=Pinyin-Simplified`, types `language`. Regions do not
/// matter, as the keyboard of any English types English. Scripts do: a computer
/// that types Simplified Chinese wants no keyboard for Traditional.
fn speaks(keyboard: &str, language: &str) -> bool {
    let name = keyboard.split('@').next().unwrap_or(keyboard);
    let mut has = name.split(['_', '-']);
    let mut wants = language.split('-');
    let same = match (has.next(), wants.next()) {
        (Some(has), Some(wants)) => has.eq_ignore_ascii_case(wants),
        _ => false,
    };
    let is_script = |part: &&str| part.len() == 4 && part.bytes().all(|b| b.is_ascii_alphabetic());
    let (has, wants) = (has.find(is_script), wants.find(is_script));
    same && match (has, wants) {
        (Some(has), Some(wants)) => has.eq_ignore_ascii_case(wants),
        _ => true,
    }
}

/// `state` with another type of keyboard and the rest as it is, whether one is
/// connected above all.
fn with_another_type(state: u64) -> u64 {
    let kind = (state >> TYPE_SHIFT) & 0xff;
    // Never 0, the type of a keyboard serve-sim connects.
    let next = kind % 0xff + 1;
    (state & !(0xff << TYPE_SHIFT)) | (next << TYPE_SHIFT)
}

#[cfg(test)]
mod tests;
