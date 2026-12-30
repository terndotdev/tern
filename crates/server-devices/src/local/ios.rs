//! iOS Simulators: whether this Mac can run them, and the settings and actions the
//! Device panel reads and changes through `xcrun simctl` and serve-sim's helpers.
//! The SSH host runs the same commands on a remote Mac.

use std::path::{Path, PathBuf};
use std::time::Duration;

use serde::Deserialize;
use serde_json::{Map, Value, json};

use super::{Commands, LocalPlatform};
use crate::host::{Detail, HostResult, HostTask, PlatformAvailability, operation};
use crate::hub::{HubCommands, ProcessLimits};
use crate::process::{Processes, executable};
use crate::{Device, DevicePlatform};

const NOT_MAC: &str = "iOS Simulators need macOS with Xcode.";
const NO_XCRUN: &str = "Xcode command line tools were not found.";
const NO_SIMULATOR: &str = "Xcode was not found. iOS Simulators need the full Xcode app, not only its command line tools. Install Xcode, open it once to finish setup, or choose it with xcode-select, then retry.";
/// Where `xcode-select -s` records the active developer folder.
const SELECTED: &str = "/var/db/xcode_select_link";
/// The folder xcrun falls back to when nothing was selected.
const DEFAULT_DEVELOPER: &str = "/Applications/Xcode.app/Contents/Developer";

/// The serve-sim helpers the hub package ships, found next to the installed hub.
#[derive(Clone, Debug, Default, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct Helpers {
    #[serde(default)]
    pub serve_sim_ax_settings: Option<String>,
    #[serde(default)]
    pub serve_sim_cli: Option<String>,
}

impl Helpers {
    /// The helpers of the hub whose entry point is `entry`, when they are installed.
    pub fn beside(entry: &Path) -> Self {
        // <install>/node_modules/expo-device-hub/dist/server/cli.mjs
        let Some(package) = entry.ancestors().nth(3) else {
            return Self::default();
        };
        let dist = package.join("vendor/serve-sim/dist");
        let present = |path: PathBuf| {
            path.is_file()
                .then(|| path.to_str().map(str::to_owned))
                .flatten()
        };
        Self {
            serve_sim_ax_settings: present(dist.join("simax/serve-sim-ax-settings")),
            serve_sim_cli: present(dist.join("serve-sim.js")),
        }
    }
}

pub(super) struct Ios;

impl Ios {
    pub fn availability(&self, processes: &Processes) -> PlatformAvailability {
        let reason = reason(processes, Path::new(SELECTED));
        PlatformAvailability {
            platform: DevicePlatform::Ios,
            available: reason.is_none(),
            reason: reason.map(str::to_owned),
        }
    }

    pub fn available(&self, processes: &Processes) -> bool {
        reason(processes, Path::new(SELECTED)).is_none()
    }
}

/// Why this machine cannot run iOS Simulators, read from files only: the summary is
/// built often and must not start a process.
fn reason(processes: &Processes, selected: &Path) -> Option<&'static str> {
    if !cfg!(target_os = "macos") {
        return Some(NOT_MAC);
    }
    if processes.find("xcrun".as_ref()).is_none() {
        return Some(NO_XCRUN);
    }
    let developer = developer_dir(processes, selected);
    if executable(&developer.join("usr/bin/simctl")) {
        None
    } else {
        Some(NO_SIMULATOR)
    }
}

/// The developer folder xcrun uses: `DEVELOPER_DIR`, then the `xcode-select` choice,
/// then Xcode in /Applications. Either may name the app bundle instead of its folder.
fn developer_dir(processes: &Processes, selected: &Path) -> PathBuf {
    let chosen = processes
        .get("DEVELOPER_DIR")
        .filter(|value| !value.is_empty())
        .map(|value| processes.cwd.join(value))
        .or_else(|| std::fs::read_link(selected).ok())
        .unwrap_or_else(|| PathBuf::from(DEFAULT_DEVELOPER));
    let inside = chosen.join("Contents/Developer");
    if inside.is_dir() { inside } else { chosen }
}

impl LocalPlatform for Ios {
    fn detail<'a>(&'a self, commands: &'a Commands, device: &'a Device) -> HostTask<'a, Detail> {
        Box::pin(async move {
            let simulator = Simulator::new(
                &*commands.processes,
                &commands.node,
                &commands.helpers,
                &device.id,
            );
            Ok(simulator.read_detail().await)
        })
    }

    fn action<'a>(
        &'a self,
        commands: &'a Commands,
        device: &'a Device,
        input: &'a Value,
    ) -> HostTask<'a, ()> {
        Box::pin(async move {
            Simulator::new(
                &*commands.processes,
                &commands.node,
                &commands.helpers,
                &device.id,
            )
            .action(input)
            .await
        })
    }
}

/// One simulator, reached through `commands` on whichever machine runs it.
pub(crate) struct Simulator<'a> {
    commands: &'a dyn HubCommands,
    node: &'a str,
    helpers: &'a Helpers,
    udid: &'a str,
}

const TEXT_SIZES: [(&str, &str); 4] = [
    ("small", "small"),
    ("default", "large"),
    ("large", "extra-extra-large"),
    ("extra-large", "accessibility-large"),
];

const TOGGLES: [(&str, &str); 4] = [
    ("reduceMotion", "reduce-motion"),
    ("reduceTransparency", "reduce-transparency"),
    ("showBorders", "show-borders"),
    ("voiceOver", "voiceover"),
];

const PRIVACY: [&str; 10] = [
    "camera",
    "microphone",
    "photos",
    "contacts",
    "calendar",
    "reminders",
    "motion",
    "media-library",
    "faceid",
    "location",
];

const COLOR_FILTERS: [&str; 5] = ["none", "grayscale", "red-green", "green-red", "blue-yellow"];

impl<'a> Simulator<'a> {
    pub fn new(
        commands: &'a dyn HubCommands,
        node: &'a str,
        helpers: &'a Helpers,
        udid: &'a str,
    ) -> Self {
        Self {
            commands,
            node,
            helpers,
            udid,
        }
    }

    /// Runs `program`, failing with the operation's name unless it exits with 0.
    async fn run(
        &self,
        program: &str,
        args: &[&str],
        input: Option<&[u8]>,
        name: &str,
    ) -> HostResult<String> {
        let limits = ProcessLimits {
            timeout: Duration::from_secs(20),
            max_output_bytes: 2 * 1024 * 1024,
        };
        let result = match input {
            Some(input) => {
                self.commands
                    .run_with_input(program, args, input, limits)
                    .await
            }
            None => self.commands.run(program, args, limits).await,
        };
        match result {
            Ok(output) if output.code == 0 => Ok(output.stdout),
            result => {
                let mut error = operation(
                    name,
                    "command_failed",
                    json!("The iOS Simulator command failed."),
                );
                error["exitCode"] = json!(match &result {
                    Ok(output) => output.code,
                    Err(error) if error.kind() == std::io::ErrorKind::TimedOut => 124,
                    Err(_) => 127,
                });
                Err(error)
            }
        }
    }

    /// `xcrun simctl <verb> <udid> <rest…>`.
    async fn simctl(&self, verb: &str, rest: &[&str], name: &str) -> HostResult<String> {
        let mut args = vec!["simctl", verb, self.udid];
        args.extend_from_slice(rest);
        self.run("xcrun", &args, None, name).await
    }

    async fn ax_settings(&self, args: &[&str]) -> HostResult<String> {
        let Some(helper) = self.helpers.serve_sim_ax_settings.as_deref() else {
            return Err(unavailable("accessibility", "helper_missing"));
        };
        let mut full = vec!["simctl", "spawn", self.udid, helper];
        full.extend_from_slice(args);
        self.run("xcrun", &full, None, "accessibility").await
    }

    /// serve-sim's own command for the hardware keyboard, which `simctl` cannot
    /// switch: it reads whether the simulator has one, or connects or disconnects it.
    /// Unlike the hub's input socket, it leaves the simulator as it was set once nobody
    /// has it open, until the simulator turns off.
    async fn hardware_keyboard(&self, set: Option<&str>) -> HostResult<String> {
        let Some(cli) = self.helpers.serve_sim_cli.as_deref() else {
            return Err(unavailable("keyboard", "helper_missing"));
        };
        let mut args = vec![cli, "ui", "hardware-keyboard"];
        args.extend(set);
        args.extend(["-d", self.udid]);
        self.run(self.node, &args, None, "keyboard").await
    }

    pub async fn read_detail(&self) -> Detail {
        let ui = |option: &'static str| async move {
            self.simctl("ui", &[option], option)
                .await
                .ok()
                .map(|value| value.trim().to_lowercase())
        };
        let (appearance, content_size, contrast, status, hardware_keyboard) = tokio::join!(
            ui("appearance"),
            ui("content_size"),
            ui("increase_contrast"),
            self.ax_settings(&["status"]),
            self.hardware_keyboard(None),
        );
        let mut settings = Map::new();
        if let Some(appearance) = appearance.filter(|value| value == "light" || value == "dark") {
            settings.insert("appearance".into(), json!(appearance));
        }
        if let Some(size) = content_size.filter(|value| !value.is_empty()) {
            settings.insert("textSize".into(), json!(text_size(&size)));
        }
        if let Some(contrast) = contrast.filter(|value| !value.is_empty()) {
            settings.insert("increaseContrast".into(), json!(contrast == "enabled"));
        }
        let keyboard = match hardware_keyboard.as_deref().map(str::trim) {
            Ok("on") => Some("hardware"),
            Ok("off") => Some("software"),
            _ => None,
        };
        if let Some(keyboard) = keyboard {
            settings.insert("keyboard".into(), json!(keyboard));
        }
        let status = status
            .ok()
            .and_then(|text| serde_json::from_str::<Map<String, Value>>(&text).ok())
            .filter(|status| status.values().all(Value::is_string));
        if let Some(status) = status {
            let text = |key: &str| status.get(key).and_then(Value::as_str);
            for (setting, key) in TOGGLES {
                match text(key) {
                    Some("on") => settings.insert(setting.into(), json!(true)),
                    Some("off") => settings.insert(setting.into(), json!(false)),
                    _ => None,
                };
            }
            if let Some(glass) = text("liquid-glass").filter(|v| matches!(*v, "clear" | "tinted")) {
                settings.insert("liquidGlass".into(), json!(glass));
            }
            if let Some(filter) = text("color-filter").filter(|v| COLOR_FILTERS.contains(v)) {
                settings.insert("colorFilter".into(), json!(filter));
            }
        }
        Detail {
            settings: Value::Object(settings),
            foreground_app: Value::Null,
        }
    }

    pub async fn action(&self, input: &Value) -> HostResult<()> {
        let kind = input["type"].as_str().unwrap_or_default();
        let value = input["value"].as_str().unwrap_or_default();
        let app = input["appId"].as_str().unwrap_or_default();
        let on_off = |on: bool| if on { "on" } else { "off" };
        match kind {
            "setAppearance" => {
                self.simctl("ui", &["appearance", value], "appearance")
                    .await?;
            }
            "setTextSize" => {
                let Some((_, category)) = TEXT_SIZES.iter().find(|(size, _)| *size == value) else {
                    return Err(unavailable(kind, "unsupported"));
                };
                self.simctl("ui", &["content_size", category], "text size")
                    .await?;
            }
            "setKeyboard" => {
                self.hardware_keyboard(Some(on_off(value == "hardware")))
                    .await?;
            }
            "setToggle" => {
                let setting = input["setting"].as_str().unwrap_or_default();
                let on = input["value"] == true;
                if setting == "increaseContrast" {
                    let state = if on { "enabled" } else { "disabled" };
                    self.simctl("ui", &["increase_contrast", state], "increase contrast")
                        .await?;
                    return Ok(());
                }
                let Some((_, option)) = TOGGLES.iter().find(|(name, _)| *name == setting) else {
                    return Err(unavailable(kind, "unsupported"));
                };
                self.ax_settings(&["set", option, on_off(on)]).await?;
            }
            "setLiquidGlass" => {
                self.ax_settings(&["set", "liquid-glass", value]).await?;
            }
            "setColorFilter" => {
                self.ax_settings(&["set", "color-filter", value]).await?;
            }
            "setLocation" => {
                let point = format!(
                    "{},{}",
                    number(&input["latitude"]),
                    number(&input["longitude"])
                );
                self.simctl("location", &["set", &point], "location")
                    .await?;
            }
            "clearLocation" => {
                self.simctl("location", &["clear"], "location").await?;
            }
            "setPermission" => self.permission(input, app).await?,
            "openUrl" => {
                let url = input["url"].as_str().unwrap_or_default();
                self.simctl("openurl", &[url], "open url").await?;
            }
            "launchApp" => {
                self.simctl("launch", &[app], "launch").await?;
            }
            "terminateApp" => {
                self.simctl("terminate", &[app], "terminate").await?;
            }
            "sendPush" => {
                let payload = match &input["payload"] {
                    Value::String(alert) => json!({ "aps": { "alert": alert } }),
                    payload @ Value::Object(_) => payload.clone(),
                    _ => {
                        return Err(operation(
                            "push",
                            "invalid_payload",
                            json!("A push payload is text or a JSON object."),
                        ));
                    }
                };
                let encoded = payload.to_string();
                self.run(
                    "xcrun",
                    &["simctl", "push", self.udid, app, "-"],
                    Some(encoded.as_bytes()),
                    "push",
                )
                .await?;
            }
            _ => return Err(unavailable(kind, "unsupported")),
        }
        Ok(())
    }

    async fn permission(&self, input: &Value, app: &str) -> HostResult<()> {
        let permission = input["permission"].as_str().unwrap_or_default();
        let decision = input["decision"].as_str().unwrap_or_default();
        if permission == "notifications" {
            // simctl has no notification permission; serve-sim edits the BulletinBoard plist.
            let Some(cli) = self.helpers.serve_sim_cli.as_deref() else {
                return Err(unavailable("permission", "helper_missing"));
            };
            self.run(
                self.node,
                &[
                    cli,
                    "permissions",
                    decision,
                    permission,
                    app,
                    "-d",
                    self.udid,
                ],
                None,
                "permission",
            )
            .await?;
            return Ok(());
        }
        if !PRIVACY.contains(&permission) {
            return Err(unavailable("permission", "unsupported"));
        }
        self.simctl("privacy", &[decision, permission, app], "permission")
            .await?;
        Ok(())
    }
}

/// The text size the Device panel shows for a simulator's content size category.
fn text_size(category: &str) -> &'static str {
    if let Some((size, _)) = TEXT_SIZES.iter().find(|(_, value)| *value == category) {
        return size;
    }
    if category.starts_with("accessibility") {
        "extra-large"
    } else if matches!(category, "extra-small" | "small" | "medium") {
        "small"
    } else if category.contains("extra") {
        "large"
    } else {
        "default"
    }
}

/// A coordinate as JavaScript prints it, so `37.0` reaches simctl as `37`.
fn number(value: &Value) -> String {
    match value.as_f64() {
        Some(number) if number.fract() == 0.0 && number.abs() < 1e15 => {
            format!("{}", number as i64)
        }
        Some(number) => number.to_string(),
        None => value.to_string(),
    }
}

fn unavailable(operation: &str, reason: &str) -> Value {
    json!({ "_tag": "DeviceActionUnavailableError", "operation": operation, "platform": "ios", "reason": reason })
}

#[cfg(all(test, unix))]
mod tests;
