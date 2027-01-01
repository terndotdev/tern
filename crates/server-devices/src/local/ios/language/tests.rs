use crate::local::ios::tests::Fixture;
use crate::local::ios::{Helpers, Simulator};

use super::{Keyboards, is_language, speaks, with_another_type};

/// A simulator by its UDID: `CHANGED` has a list the user changed and typed
/// English last, `SHRINKING` loses the Korean keyboard of that list as soon as
/// English is set, `FRESH` has the list iOS starts with and was never typed in,
/// `USED` has that list and was, and `fail` answers nothing.
const XCRUN: &str = r#"#!/bin/sh
case "$*" in
  *" read "*|"simctl notify_get_state "*|"simctl getenv "*) ;;
  *) printf '%s\n' "$*" >> "$FAKE_LOG";;
esac
case "$*" in
  *fail*) exit 3;;
  "simctl spawn FRESH defaults read com.apple.keyboard.preferences") exit 1;;
  "simctl spawn "*" defaults read com.apple.keyboard.preferences") printf '{\n    DictationLanguagesEnabled =     {\n        "ko_KR" = 1;\n    };\n    HWKeyboardCapsLockRomanSwitch = 1;\n    KeyboardLastUsed = "en_US@sw=QWERTY;hw=Automatic";\n    KeyboardLastUsedForLanguage =     {\n        "en_US" = "en_US@sw=QWERTY;hw=Automatic";\n        "ko_KR" = "ko_KR@sw=Korean10Key;hw=Automatic";\n    };\n}\n';;
  "simctl spawn SHRINKING defaults read -g AppleKeyboards")
    case "$(/bin/cat "$FAKE_LOG" 2>/dev/null)" in
      *"-string en_US"*) printf '(\n    "en_US@sw=QWERTY;hw=Automatic"\n)\n';;
      *) printf '(\n    "en_US@sw=QWERTY;hw=Automatic",\n    "ko_KR@sw=Korean;hw=Automatic"\n)\n';;
    esac;;
  "simctl spawn CHANGED defaults read -g AppleKeyboards") printf '(\n    "en_US@sw=QWERTY;hw=Automatic",\n    "ko_KR@sw=Korean;hw=Automatic",\n    "emoji@sw=Emoji"\n)\n';;
  *" AppleKeyboards") exit 1;;
  *" ApplePasscodeKeyboards") printf '(\n    "ko_KR",\n    "en_US",\n    emoji,\n    "zh_Hans-Pinyin@sw=Pinyin-Simplified"\n)\n';;
  *" SIMULATOR_ROOT") echo '/iOS 27.simruntime/Root';;
  "simctl notify_get_state "*) echo 2621441;;
esac
"#;

const PLUTIL: &str = r#"#!/bin/sh
printf 'plutil %s\n' "$*" >> "$FAKE_LOG"
echo Korean
"#;

/// What tern runs to have the simulator `udid` type in each of `languages` in
/// turn, without what only reads its settings, and whether the last one worked.
async fn run(udid: &str, languages: &[&str]) -> (Vec<String>, bool) {
    let fixture = Fixture::new().unwrap();
    fixture.tool("xcrun", XCRUN).unwrap();
    fixture.tool("plutil", PLUTIL).unwrap();
    let helpers = Helpers::default();
    let simulator = Simulator::new(&fixture.processes, "node", &helpers, udid);
    let mut known = Keyboards::default();
    let mut worked = false;
    for language in languages {
        let set = simulator.set_keyboard_language(language, &mut known);
        worked = set.await.is_ok();
    }
    (fixture.log(), worked)
}

/// The keyboards written, as the last one iOS used.
fn written(log: &[String]) -> Vec<&str> {
    let value = |line: &'_ String| line.find("-string ").map(|at| at + "-string ".len());
    log.iter()
        .filter_map(|line| Some(&line[value(line)?..]))
        .collect()
}

#[tokio::test]
async fn a_language_is_set_to_the_keyboard_the_user_has_for_it() {
    let (log, worked) = run("CHANGED", &["ko"]).await;
    assert!(worked);
    assert_eq!(
        log,
        [
            "simctl spawn CHANGED defaults write com.apple.keyboard.preferences KeyboardLastUsed -string ko_KR@sw=Korean;hw=Automatic",
            // Connected (1) as before, with type 41 in place of 40.
            "simctl spawn CHANGED notifyutil -z 150 -p AppleKeyboardsPreferencesChangedNotification -s GSEventHardwareKeyboardAttached 2686977",
        ]
    );
}

#[tokio::test]
async fn nothing_changes_for_the_language_in_use_or_one_without_a_keyboard() {
    for language in ["en", "en-GB", "fr", "zh-Hans"] {
        assert_eq!(
            run("CHANGED", &[language]).await,
            (vec![], true),
            "{language}"
        );
    }
}

#[tokio::test]
async fn a_list_nobody_changed_names_the_keyboards_without_their_layouts() {
    let (log, worked) = run("FRESH", &["ko"]).await;
    assert!(worked);
    assert_eq!(
        log[0],
        "plutil -extract UIKeyboardSupportedInputModes.ko_KR.SWLayouts.0 raw /iOS 27.simruntime/Root/System/Library/TextInput/TextInput_ko.bundle/InputMode_ko.plist"
    );
    assert_eq!(written(&log), ["ko_KR@sw=Korean;hw=Automatic"]);
    // The layout the user typed with last is kept.
    let (log, _) = run("USED", &["ko"]).await;
    assert_eq!(written(&log), ["ko_KR@sw=Korean10Key;hw=Automatic"]);
    let (log, _) = run("FRESH", &["zh-Hans"]).await;
    assert_eq!(
        written(&log),
        ["zh_Hans-Pinyin@sw=Pinyin-Simplified;hw=Automatic"]
    );
}

/// The fixture goes on saying that English was used last, as a slow simulator
/// would, so a switch back shows that it is not asked.
#[tokio::test]
async fn a_switch_back_goes_by_what_tern_set_and_a_check_by_what_ios_says() {
    let (log, _) = run("CHANGED", &["ko", "en", "ko"]).await;
    let [korean, english] = [
        "ko_KR@sw=Korean;hw=Automatic",
        "en_US@sw=QWERTY;hw=Automatic",
    ];
    assert_eq!(written(&log), [korean, english, korean]);
    // Asked again for Korean, it finds that the user went back to English in iOS.
    let (log, _) = run("CHANGED", &["ko", "ko"]).await;
    assert_eq!(written(&log), [korean, korean]);
    // And for English, that there is nothing to do.
    let (log, _) = run("CHANGED", &["en", "en"]).await;
    assert!(written(&log).is_empty());
}

#[tokio::test]
async fn a_keyboard_the_user_removed_is_not_set_again() {
    let (log, worked) = run("SHRINKING", &["ko", "en", "en", "ko"]).await;
    assert!(worked);
    assert_eq!(
        written(&log),
        [
            "ko_KR@sw=Korean;hw=Automatic",
            "en_US@sw=QWERTY;hw=Automatic"
        ]
    );
}

#[tokio::test]
async fn a_simulator_that_does_not_answer_is_left_alone() {
    assert_eq!(run("fail", &["ko"]).await, (vec![], false));
}

#[test]
fn a_keyboard_types_its_language_whatever_its_region() {
    for (keyboard, language, same) in [
        ("ko_KR@sw=Korean;hw=Automatic", "ko", true),
        ("en_GB@sw=QWERTY;hw=British", "en", true),
        ("en_US", "en-GB", true),
        ("ja_JP-Kana@sw=Kana;hw=Automatic", "ja", true),
        ("zh_Hans-Pinyin@sw=Pinyin-Simplified", "zh-Hans", true),
        ("zh_Hant-Zhuyin", "zh-Hans", false),
        ("zh_Hant-Zhuyin", "zh", true),
        ("emoji@sw=Emoji", "em", false),
        ("fr_FR", "fil", false),
    ] {
        assert_eq!(speaks(keyboard, language), same, "{keyboard} {language}");
    }
}

#[test]
fn a_new_type_leaves_the_rest_of_the_state() {
    for (state, next) in [
        (0x01_0001, 0x02_0001),
        (0x00_0001, 0x01_0001),
        // Without a hardware keyboard, and one with a country.
        (0x05_0000, 0x06_0000),
        (0x05_1001, 0x06_1001),
        // Past the last type comes the first one that is not 0.
        (0xff_0001, 0x01_0001),
        (0x1_0007_0001, 0x1_0008_0001),
    ] {
        assert_eq!(with_another_type(state), next, "{state:#x}");
    }
}

#[test]
fn only_a_language_passes_as_one() {
    for language in ["ko", "zh-Hans", "en-GB", "sr-Latn-RS"] {
        assert!(is_language(language), "{language}");
    }
    for other in [
        "",
        "-",
        "ko-",
        "../ko",
        "ko KR",
        "ko_KR",
        "한국어",
        &"a".repeat(36),
    ] {
        assert!(!is_language(other), "{other}");
    }
}
