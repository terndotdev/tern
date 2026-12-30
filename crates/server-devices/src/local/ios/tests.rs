use std::fs;
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};

use serde_json::{Value, json};

use super::{Helpers, Simulator, number, reason, text_size};
use crate::process::Processes;

const XCRUN: &str = r#"#!/bin/sh
printf '%s\n' "$*" >> "$FAKE_LOG"
if [ "$2" = push ]; then /bin/cat >> "$FAKE_LOG"; printf '\n' >> "$FAKE_LOG"; fi
case "$*" in
  *fail*) exit 3;;
  "simctl ui "*" appearance") echo Dark;;
  "simctl ui "*" content_size") echo extra-large;;
  "simctl ui "*" increase_contrast") echo enabled;;
  "simctl spawn "*" status") echo '{"reduce-motion":"on","voiceover":"off","show-borders":"maybe","liquid-glass":"tinted","color-filter":"grayscale"}';;
esac
"#;

const NODE: &str = r#"#!/bin/sh
printf 'node %s\n' "$*" >> "$FAKE_LOG"
case "$*" in
  *" ui hardware-keyboard -d OLD-HUB") echo 'unknown option: hardware-keyboard' >&2; exit 1;;
  *" ui hardware-keyboard -d TYPED") echo off;;
  *" ui hardware-keyboard -d "*) echo on;;
esac
"#;

struct Fixture {
    scratch: tempfile::TempDir,
    processes: Processes,
}

impl Fixture {
    fn new() -> std::io::Result<Self> {
        let scratch = tempfile::tempdir()?;
        let bin = scratch.path().join("bin");
        fs::create_dir_all(&bin)?;
        let mut processes = Processes::new(scratch.path());
        processes.env.clear();
        processes
            .env
            .insert("PATH".into(), bin.clone().into_os_string());
        processes.env.insert(
            "FAKE_LOG".into(),
            scratch.path().join("log").into_os_string(),
        );
        Ok(Self { scratch, processes })
    }

    fn base(&self) -> &Path {
        self.scratch.path()
    }

    fn tool(&self, name: &str, script: &str) -> std::io::Result<PathBuf> {
        let path = self.base().join("bin").join(name);
        write_executable(&path, script)?;
        Ok(path)
    }

    fn log(&self) -> Vec<String> {
        fs::read_to_string(self.base().join("log"))
            .unwrap_or_default()
            .lines()
            .map(str::to_owned)
            .collect()
    }
}

fn write_executable(path: &Path, script: &str) -> std::io::Result<()> {
    fs::create_dir_all(
        path.parent()
            .ok_or_else(|| std::io::Error::other("missing tool directory"))?,
    )?;
    fs::write(path, script)?;
    fs::set_permissions(path, fs::Permissions::from_mode(0o755))
}

fn helpers() -> Helpers {
    Helpers {
        serve_sim_ax_settings: Some("/hub/simax/serve-sim-ax-settings".into()),
        serve_sim_cli: Some("/hub/serve-sim.js".into()),
    }
}

#[cfg(target_os = "macos")]
#[test]
fn a_mac_needs_xcrun_and_the_simulator_of_the_selected_xcode() {
    let mut fixture = Fixture::new().unwrap();
    let selected = fixture.base().join("xcode_select_link");
    assert_eq!(reason(&fixture.processes, &selected), Some(super::NO_XCRUN));

    fixture.tool("xcrun", XCRUN).unwrap();
    let tools_only = fixture.base().join("CommandLineTools");
    fs::create_dir_all(tools_only.join("usr/bin")).unwrap();
    std::os::unix::fs::symlink(&tools_only, &selected).unwrap();
    assert_eq!(
        reason(&fixture.processes, &selected),
        Some(super::NO_SIMULATOR),
        "command line tools alone have no simctl"
    );

    // DEVELOPER_DIR wins over the selection, and may name the app bundle.
    let app = fixture.base().join("Xcode-beta.app");
    write_executable(
        &app.join("Contents/Developer/usr/bin/simctl"),
        "#!/bin/sh\n",
    )
    .unwrap();
    fixture
        .processes
        .env
        .insert("DEVELOPER_DIR".into(), app.clone().into_os_string());
    assert_eq!(reason(&fixture.processes, &selected), None);

    fixture
        .processes
        .env
        .remove(std::ffi::OsStr::new("DEVELOPER_DIR"));
    fs::remove_file(&selected).unwrap();
    std::os::unix::fs::symlink(app.join("Contents/Developer"), &selected).unwrap();
    assert_eq!(reason(&fixture.processes, &selected), None);
}

#[cfg(not(target_os = "macos"))]
#[test]
fn only_a_mac_runs_ios_simulators() {
    let fixture = Fixture::new().unwrap();
    fixture.tool("xcrun", XCRUN).unwrap();
    assert_eq!(
        reason(&fixture.processes, Path::new("/nonexistent")),
        Some(super::NOT_MAC)
    );
}

#[test]
fn helpers_are_found_beside_the_installed_hub() {
    let fixture = Fixture::new().unwrap();
    let package = fixture.base().join("node_modules/expo-device-hub");
    let entry = package.join("dist/server/cli.mjs");
    assert_eq!(Helpers::beside(&entry), Helpers::default());
    let cli = package.join("vendor/serve-sim/dist/serve-sim.js");
    write_executable(&cli, "").unwrap();
    let found = Helpers::beside(&entry);
    assert_eq!(found.serve_sim_cli.as_deref(), cli.to_str());
    assert_eq!(found.serve_sim_ax_settings, None);
}

#[tokio::test]
async fn detail_reads_simctl_and_the_accessibility_helper() {
    let fixture = Fixture::new().unwrap();
    fixture.tool("xcrun", XCRUN).unwrap();
    fixture.tool("node", NODE).unwrap();
    let helpers = helpers();
    let detail = Simulator::new(&fixture.processes, "node", &helpers, "SIM-1")
        .read_detail()
        .await;
    assert_eq!(
        detail.settings,
        json!({
            "appearance": "dark",
            "textSize": "large",
            "keyboard": "hardware",
            "increaseContrast": true,
            "reduceMotion": true,
            "voiceOver": false,
            "liquidGlass": "tinted",
            "colorFilter": "grayscale",
        })
    );
    assert_eq!(detail.foreground_app, Value::Null);

    // Without the helper or a working simctl, the detail is simply empty.
    let empty = Simulator::new(&fixture.processes, "node", &Helpers::default(), "fail")
        .read_detail()
        .await;
    assert_eq!(empty.settings, json!({}));
}

#[tokio::test]
async fn the_keyboard_is_the_hardware_one_unless_the_hub_says_otherwise() {
    let fixture = Fixture::new().unwrap();
    fixture.tool("xcrun", XCRUN).unwrap();
    fixture.tool("node", NODE).unwrap();
    let helpers = helpers();
    let keyboard = |udid: &'static str| {
        let simulator = Simulator::new(&fixture.processes, "node", &helpers, udid);
        async move { simulator.read_detail().await.settings["keyboard"].clone() }
    };
    assert_eq!(keyboard("SIM-1").await, "hardware");
    assert_eq!(keyboard("TYPED").await, "software");
    // A hub that cannot switch it leaves the setting out, and the rest stays.
    assert_eq!(keyboard("OLD-HUB").await, Value::Null);
    let rest = Simulator::new(&fixture.processes, "node", &helpers, "OLD-HUB")
        .read_detail()
        .await;
    assert_eq!(rest.settings["appearance"], "dark");
}

#[tokio::test]
async fn actions_run_the_simctl_commands_upstream_runs() {
    let fixture = Fixture::new().unwrap();
    fixture.tool("xcrun", XCRUN).unwrap();
    let node = fixture.tool("node", NODE).unwrap();
    let node = node.to_str().unwrap();
    let helpers = helpers();
    let simulator = Simulator::new(&fixture.processes, node, &helpers, "SIM-1");
    for input in [
        json!({ "type": "setAppearance", "value": "dark" }),
        json!({ "type": "setTextSize", "value": "extra-large" }),
        json!({ "type": "setKeyboard", "value": "hardware" }),
        json!({ "type": "setKeyboard", "value": "software" }),
        json!({ "type": "setToggle", "setting": "increaseContrast", "value": true }),
        json!({ "type": "setToggle", "setting": "voiceOver", "value": false }),
        json!({ "type": "setLiquidGlass", "value": "clear" }),
        json!({ "type": "setColorFilter", "value": "red-green" }),
        json!({ "type": "setLocation", "latitude": 37.0, "longitude": -122.25 }),
        json!({ "type": "clearLocation" }),
        json!({ "type": "setPermission", "appId": "app.fake", "permission": "location", "decision": "reset" }),
        json!({ "type": "setPermission", "appId": "app.fake", "permission": "notifications", "decision": "grant" }),
        json!({ "type": "openUrl", "url": "myapp://a b" }),
        json!({ "type": "launchApp", "appId": "app.fake" }),
        json!({ "type": "terminateApp", "appId": "app.fake" }),
        json!({ "type": "sendPush", "appId": "app.fake", "payload": { "aps": { "badge": 2 } } }),
        json!({ "type": "sendPush", "appId": "app.fake", "payload": "Hello" }),
    ] {
        simulator.action(&input).await.unwrap();
    }
    assert_eq!(
        fixture.log(),
        [
            "simctl ui SIM-1 appearance dark".to_owned(),
            "simctl ui SIM-1 content_size accessibility-large".into(),
            "node /hub/serve-sim.js ui hardware-keyboard on -d SIM-1".into(),
            "node /hub/serve-sim.js ui hardware-keyboard off -d SIM-1".into(),
            "simctl ui SIM-1 increase_contrast enabled".into(),
            "simctl spawn SIM-1 /hub/simax/serve-sim-ax-settings set voiceover off".into(),
            "simctl spawn SIM-1 /hub/simax/serve-sim-ax-settings set liquid-glass clear".into(),
            "simctl spawn SIM-1 /hub/simax/serve-sim-ax-settings set color-filter red-green".into(),
            "simctl location SIM-1 set 37,-122.25".into(),
            "simctl location SIM-1 clear".into(),
            "simctl privacy SIM-1 reset location app.fake".into(),
            "node /hub/serve-sim.js permissions grant notifications app.fake -d SIM-1".into(),
            "simctl openurl SIM-1 myapp://a b".into(),
            "simctl launch SIM-1 app.fake".into(),
            "simctl terminate SIM-1 app.fake".into(),
            "simctl push SIM-1 app.fake -".into(),
            r#"{"aps":{"badge":2}}"#.into(),
            "simctl push SIM-1 app.fake -".into(),
            r#"{"aps":{"alert":"Hello"}}"#.into(),
        ]
    );
}

#[tokio::test]
async fn actions_explain_what_they_cannot_do() {
    let fixture = Fixture::new().unwrap();
    fixture.tool("xcrun", XCRUN).unwrap();
    let none = Helpers::default();
    let simulator = &Simulator::new(&fixture.processes, "node", &none, "SIM-1");
    let error = |value: Value| async move { simulator.action(&value).await.unwrap_err() };

    for (input, operation) in [
        (json!({ "type": "shake" }), "shake"),
        (
            json!({ "type": "setOrientation", "value": "portrait" }),
            "setOrientation",
        ),
        (
            json!({ "type": "setToggle", "setting": "networkEnabled", "value": true }),
            "setToggle",
        ),
    ] {
        assert_eq!(
            error(input).await,
            json!({ "_tag": "DeviceActionUnavailableError", "operation": operation, "platform": "ios", "reason": "unsupported" })
        );
    }
    let missing =
        error(json!({ "type": "setToggle", "setting": "reduceMotion", "value": true })).await;
    assert_eq!(missing["operation"], "accessibility");
    assert_eq!(missing["reason"], "helper_missing");
    let missing = error(json!({ "type": "setPermission", "appId": "a", "permission": "notifications", "decision": "grant" })).await;
    assert_eq!(missing["operation"], "permission");
    assert_eq!(missing["reason"], "helper_missing");
    let missing = error(json!({ "type": "setKeyboard", "value": "software" })).await;
    assert_eq!(missing["operation"], "keyboard");
    assert_eq!(missing["reason"], "helper_missing");

    let failed = Simulator::new(&fixture.processes, "node", &none, "fail")
        .action(&json!({ "type": "launchApp", "appId": "app.fake" }))
        .await
        .unwrap_err();
    assert_eq!(failed["_tag"], "DeviceOperationError");
    assert_eq!(failed["operation"], "launch");
    assert_eq!(failed["reason"], "command_failed");
    assert_eq!(failed["exitCode"], 3);

    // Without xcrun at all, the command cannot start.
    let bare = Fixture::new().unwrap();
    let failed = Simulator::new(&bare.processes, "node", &none, "SIM-1")
        .action(&json!({ "type": "clearLocation" }))
        .await
        .unwrap_err();
    assert_eq!(failed["exitCode"], 127);
}

#[test]
fn content_size_categories_map_to_the_panel_sizes() {
    for (category, size) in [
        ("small", "small"),
        ("large", "default"),
        ("extra-extra-large", "large"),
        ("accessibility-large", "extra-large"),
        ("accessibility-extra-extra-extra-large", "extra-large"),
        ("extra-small", "small"),
        ("medium", "small"),
        ("extra-large", "large"),
        ("unknown", "default"),
    ] {
        assert_eq!(text_size(category), size, "{category}");
    }
    assert_eq!(number(&json!(37.0)), "37");
    assert_eq!(number(&json!(-122.4194)), "-122.4194");
    assert_eq!(number(&json!(0)), "0");
}

#[test]
fn a_stale_hub_is_recognized_by_its_whole_command_line() {
    use super::super::hub::hub_command;
    let entry =
        "/base/tools/expo-device-hub/0.26.1/node_modules/expo-device-hub/dist/server/cli.mjs";
    let line = format!(
        "/opt/node/bin/node {entry} --port 41000 --host 127.0.0.1 --require-token --hide-sidebar --hide-boot-device\n"
    );
    assert!(hub_command(&line, entry, 41000));
    assert!(!hub_command(&line, entry, 41001));
    assert!(!hub_command(&line, "/other/cli.mjs", 41000));
    assert!(!hub_command("vim notes.txt", entry, 41000));
}
