//! Android SDK discovery and the local Android platform's adb operations.

use std::ffi::{OsStr, OsString};
use std::path::{Path, PathBuf};
use std::sync::LazyLock;
use std::time::Duration;

use regex::Regex;
use serde_json::{Map, Value, json};

use super::{Commands, LocalPlatform};
use crate::host::{Detail, HostResult, HostTask, PlatformAvailability, operation};
use crate::hub::{HubCommands, ProcessLimits};
use crate::process::{Processes, executable};
use crate::{Device, DevicePlatform};

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub(super) struct AndroidSdk {
    pub root: Option<PathBuf>,
    pub adb: bool,
    pub emulator: bool,
}

/// Where Homebrew's `android-commandlinetools` keeps the SDK its `sdkmanager` installs
/// Platform-Tools and the emulator into: Apple silicon's prefix, then Intel's.
#[cfg(target_os = "macos")]
const HOMEBREW_SDKS: &[&str] = &[
    "/opt/homebrew/share/android-commandlinetools",
    "/usr/local/share/android-commandlinetools",
];
#[cfg(not(target_os = "macos"))]
const HOMEBREW_SDKS: &[&str] = &[];

impl AndroidSdk {
    pub fn discover(processes: &Processes) -> Self {
        Self::discover_among(processes, HOMEBREW_SDKS.iter().map(PathBuf::from))
    }

    /// [`discover`](Self::discover), with `installed` as the package managers' SDKs, looked at
    /// after `ANDROID_HOME`, `ANDROID_SDK_ROOT` and Android Studio's folders but before `PATH`.
    fn discover_among(processes: &Processes, installed: impl IntoIterator<Item = PathBuf>) -> Self {
        let configured: Vec<_> = ["ANDROID_HOME", "ANDROID_SDK_ROOT"]
            .into_iter()
            .filter_map(|name| processes.get(name))
            .filter_map(|value| {
                let root = value.to_string_lossy();
                let root = root.trim();
                (!root.is_empty()).then(|| processes.cwd.join(root))
            })
            .collect();
        let home = processes
            .get("HOME")
            .or_else(|| processes.get("USERPROFILE"))
            .map(Path::new);
        let win_home = processes
            .get("LOCALAPPDATA")
            .map(PathBuf::from)
            .or_else(|| home.map(|home| home.join("AppData/Local")));
        let defaults = [
            home.map(|home| home.join("Library/Android/sdk")),
            home.map(|home| home.join("Android/Sdk")),
            win_home.map(|home| home.join("Android/Sdk")),
        ];
        for root in configured
            .iter()
            .cloned()
            .chain(defaults.into_iter().flatten())
            .chain(installed)
        {
            let sdk = Self::at(root);
            if sdk.adb || sdk.emulator {
                return sdk;
            }
        }
        if let Some(search) = processes.get("PATH") {
            for dir in std::env::split_paths(search).filter(|dir| !dir.as_os_str().is_empty()) {
                let adb = processes.cwd.join(dir).join(adb_name());
                if executable(&adb) {
                    let real = tern_server_paths::canonicalize(&adb).unwrap_or(adb);
                    if let Some(root) = real.parent().and_then(Path::parent) {
                        let sdk = Self::at(root.to_owned());
                        if sdk.adb || sdk.emulator {
                            return sdk;
                        }
                    }
                }
            }
        }
        configured
            .into_iter()
            .next()
            .map_or_else(Self::default, Self::at)
    }

    fn at(root: PathBuf) -> Self {
        let adb = executable(&root.join("platform-tools").join(adb_name()));
        let emulator = executable(&root.join("emulator").join(emulator_name()));
        Self {
            root: Some(root),
            adb,
            emulator,
        }
    }

    pub fn availability(&self) -> PlatformAvailability {
        let reason = match &self.root {
            None => Some("Android SDK was not found. Install it with Android Studio or set ANDROID_HOME to your SDK directory.".into()),
            Some(root) if !self.adb => Some(format!(
                "Android SDK Platform-Tools are missing from {}. Install them in Android Studio's SDK Manager.", root.display()
            )),
            _ => None,
        };
        PlatformAvailability {
            platform: DevicePlatform::Android,
            available: self.adb,
            reason,
        }
    }

    pub fn process_env(&self, base: &Processes) -> Processes {
        let mut processes = base.clone();
        if let Some(root) = &self.root {
            processes
                .env
                .insert("ANDROID_HOME".into(), root.as_os_str().to_owned());
            // The deprecated name, when set, names the same SDK, so every tool agrees on one.
            if base.get("ANDROID_SDK_ROOT").is_some() {
                processes
                    .env
                    .insert("ANDROID_SDK_ROOT".into(), root.as_os_str().to_owned());
            }
            let prefix = [root.join("platform-tools"), root.join("emulator")];
            let original = base.get("PATH").into_iter().flat_map(std::env::split_paths);
            if let Ok(path) = std::env::join_paths(prefix.into_iter().chain(original)) {
                processes.env.insert("PATH".into(), path);
            }
        }
        processes
    }

    pub async fn hub_env(&self, base: &Processes) -> Processes {
        static EMULATED: LazyLock<Result<Regex, regex::Error>> =
            LazyLock::new(|| Regex::new(r"\bemulated\b"));
        static IMAGEFILE: LazyLock<Result<Regex, regex::Error>> =
            LazyLock::new(|| Regex::new(r"\bimagefile\b"));
        let mut processes = self.process_env(base);
        processes.env.insert("FORCE_COLOR".into(), "0".into());
        processes.env.insert("NO_COLOR".into(), "1".into());
        if self.emulator
            && let Some(root) = &self.root
        {
            let emulator = root.join("emulator").join(emulator_name());
            let mut overrides = Vec::new();
            for (facing, arg) in [
                ("front", "-help-camera-front"),
                ("back", "-help-camera-back"),
            ] {
                let output = processes
                    .capture(emulator.as_os_str(), &[OsStr::new(arg)], limits(5))
                    .await;
                if let Ok(output) = output {
                    let text = format!("{}\n{}", output.stdout, output.stderr);
                    if output.code == 0
                        && EMULATED
                            .as_ref()
                            .is_ok_and(|pattern| pattern.is_match(&text))
                        && IMAGEFILE
                            .as_ref()
                            .is_ok_and(|pattern| !pattern.is_match(&text))
                    {
                        overrides.push(format!("-camera-{facing} emulated"));
                    }
                }
            }
            if !overrides.is_empty() {
                let mut args = OsString::from(overrides.join(" "));
                if let Some(extra) = base
                    .get("EXPO_DEVICE_HUB_EMULATOR_EXTRA_ARGS")
                    .filter(|s| !s.is_empty())
                {
                    args.push(" ");
                    args.push(extra);
                }
                processes
                    .env
                    .insert("EXPO_DEVICE_HUB_EMULATOR_EXTRA_ARGS".into(), args);
            }
        }
        #[cfg(target_os = "linux")]
        if !processes.env.contains_key(OsStr::new("XDG_RUNTIME_DIR")) {
            use std::os::unix::fs::MetadataExt;
            let uid = nix::unistd::Uid::current().as_raw();
            let path = PathBuf::from(format!("/run/user/{uid}"));
            if path
                .metadata()
                .is_ok_and(|info| info.is_dir() && info.uid() == uid)
            {
                processes
                    .env
                    .insert("XDG_RUNTIME_DIR".into(), path.into_os_string());
            }
        }
        processes
    }
}

fn adb_name() -> &'static str {
    if cfg!(windows) { "adb.exe" } else { "adb" }
}

fn emulator_name() -> &'static str {
    if cfg!(windows) {
        "emulator.exe"
    } else {
        "emulator"
    }
}

pub(super) struct Android;

impl LocalPlatform for Android {
    fn detail<'a>(&'a self, commands: &'a Commands, device: &'a Device) -> HostTask<'a, Detail> {
        Box::pin(async move { Ok(read_detail(&*commands.processes, &device.id).await) })
    }

    fn action<'a>(
        &'a self,
        commands: &'a Commands,
        device: &'a Device,
        input: &'a Value,
    ) -> HostTask<'a, ()> {
        Box::pin(action(&*commands.processes, &device.id, input))
    }

    fn prepare_open<'a>(&'a self, commands: &'a Commands, device: &'a Device) -> HostTask<'a, ()> {
        Box::pin(async move {
            let commands = &commands.processes;
            if device.physical {
                return Ok(());
            }
            static ENCODER: LazyLock<Result<Regex, regex::Error>> =
                LazyLock::new(|| Regex::new(r"(?m)^\s*V\S*[ \t]+libx264(?:[ \t]|$)"));
            let executable = commands
                .get("SERVE_EMU_FFMPEG")
                .and_then(OsStr::to_str)
                .map(str::trim)
                .filter(|value| !value.is_empty())
                .unwrap_or("ffmpeg");
            let encoders = commands
                .run(executable, &["-hide_banner", "-encoders"], limits(10))
                .await;
            if encoders.is_ok_and(|output| {
                output.code == 0
                    && (ENCODER
                        .as_ref()
                        .is_ok_and(|pattern| pattern.is_match(&output.stdout))
                        || ENCODER
                            .as_ref()
                            .is_ok_and(|pattern| pattern.is_match(&output.stderr)))
            }) {
                return Ok(());
            }
            Err(json!({
                "_tag": "DevicePlatformUnavailableError", "hostId": "local", "platform": "android",
                "reason": "Android emulator video needs working ffmpeg with the libx264 encoder. Install it on the device host's PATH or set SERVE_EMU_FFMPEG there, then retry opening the emulator.",
            }))
        })
    }
}

fn limits(seconds: u64) -> ProcessLimits {
    ProcessLimits {
        timeout: Duration::from_secs(seconds),
        max_output_bytes: 2 * 1024 * 1024,
    }
}

async fn adb(
    commands: &dyn HubCommands,
    serial: &str,
    args: &[&str],
    name: &str,
) -> HostResult<String> {
    let mut full = vec!["-s", serial];
    full.extend_from_slice(args);
    match commands.run(adb_name(), &full, limits(20)).await {
        Ok(output) if output.code == 0 => Ok(output.stdout.trim().to_owned()),
        result => {
            let mut error = operation(
                name,
                "command_failed",
                json!("The Android device command failed."),
            );
            if let Ok(output) = result {
                error["exitCode"] = json!(output.code);
            }
            Err(error)
        }
    }
}

async fn shell(
    commands: &dyn HubCommands,
    serial: &str,
    args: &[&str],
    name: &str,
) -> HostResult<String> {
    // adb joins the arguments after "shell" before Android parses them.
    let quoted: Vec<_> = args.iter().map(|value| quote(value)).collect();
    let mut joined = vec!["shell"];
    joined.extend(quoted.iter().map(String::as_str));
    adb(commands, serial, &joined, name).await
}

fn quote(value: &str) -> String {
    if !value.is_empty()
        && value
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || b"_@%+=:,./-".contains(&byte))
    {
        value.to_owned()
    } else {
        format!("'{}'", value.replace('\'', "'\\''"))
    }
}

const TEXT_SCALES: [(&str, &str); 4] = [
    ("small", "0.85"),
    ("default", "1.0"),
    ("large", "1.15"),
    ("extra-large", "1.3"),
];
static FOCUS: LazyLock<Result<Regex, regex::Error>> =
    LazyLock::new(|| Regex::new(r"m(?:CurrentFocus|FocusedApp)=\w+\{[^ ]+ u\d+ ([^/ ]+)/"));

pub(crate) async fn read_detail(commands: &dyn HubCommands, serial: &str) -> Detail {
    let (night, font, animator, wifi, window, facing) = tokio::join!(
        shell(commands, serial, &["cmd", "uimode", "night"], "appearance"),
        shell(
            commands,
            serial,
            &["settings", "get", "system", "font_scale"],
            "text size"
        ),
        shell(
            commands,
            serial,
            &["settings", "get", "global", "animator_duration_scale"],
            "reduce motion"
        ),
        shell(
            commands,
            serial,
            &["settings", "get", "global", "wifi_on"],
            "network"
        ),
        shell(commands, serial, &["dumpsys", "window"], "foreground app"),
        facing(commands, serial),
    );
    let mut settings = Map::new();
    if let Ok(night) = night {
        if night.contains("yes") {
            settings.insert("appearance".into(), json!("dark"));
        } else if night.contains("no") {
            settings.insert("appearance".into(), json!("light"));
        }
    }
    if let Some(scale) = font
        .ok()
        .and_then(|font| font.parse::<f64>().ok())
        .filter(|scale| scale.is_finite())
    {
        let size = if scale <= 0.9 {
            "small"
        } else if scale >= 1.25 {
            "extra-large"
        } else if scale >= 1.1 {
            "large"
        } else {
            "default"
        };
        settings.insert("textSize".into(), json!(size));
    }
    if let Ok(animator) = animator
        && animator != "null"
    {
        settings.insert(
            "reduceMotion".into(),
            json!(animator.parse::<f64>().ok() == Some(0.0)),
        );
    }
    if let Ok(wifi) = wifi
        && matches!(wifi.as_str(), "0" | "1")
    {
        settings.insert("networkEnabled".into(), json!(wifi == "1"));
    }
    if let Some(facing) = facing {
        settings.insert("orientation".into(), json!(facing));
    }
    let foreground_app = window
        .ok()
        .and_then(|focus| {
            FOCUS
                .as_ref()
                .ok()?
                .captures(&focus)
                .map(|match_| json!({ "id": &match_[1] }))
        })
        .unwrap_or(Value::Null);
    Detail {
        settings: Value::Object(settings),
        foreground_app,
    }
}

pub(crate) async fn action(
    commands: &dyn HubCommands,
    serial: &str,
    input: &Value,
) -> HostResult<()> {
    let kind = input["type"].as_str().unwrap_or_default();
    let value = input["value"].as_str().unwrap_or_default();
    let app = input["appId"].as_str().unwrap_or_default();
    match kind {
        "setAppearance" => {
            shell(
                commands,
                serial,
                &[
                    "cmd",
                    "uimode",
                    "night",
                    if value == "dark" { "yes" } else { "no" },
                ],
                "appearance",
            )
            .await?
        }
        "setTextSize" => {
            let scale = TEXT_SCALES
                .iter()
                .find(|(size, _)| *size == value)
                .map_or("1.0", |(_, arg)| arg);
            shell(
                commands,
                serial,
                &["settings", "put", "system", "font_scale", scale],
                "text size",
            )
            .await?
        }
        "setToggle" if input["setting"] == "networkEnabled" => {
            let value = if input["value"] == true {
                "enable"
            } else {
                "disable"
            };
            shell(commands, serial, &["svc", "wifi", value], "network").await?;
            shell(commands, serial, &["svc", "data", value], "network").await?
        }
        "setToggle" if input["setting"] == "reduceMotion" => {
            let scale = if input["value"] == true { "0" } else { "1" };
            for key in [
                "animator_duration_scale",
                "transition_animation_scale",
                "window_animation_scale",
            ] {
                shell(
                    commands,
                    serial,
                    &["settings", "put", "global", key, scale],
                    "reduce motion",
                )
                .await?;
            }
            return Ok(());
        }
        "setOrientation" => {
            orientation(commands, serial, value).await?;
            return Ok(());
        }
        "setLocation" => {
            let longitude = input["longitude"].to_string();
            let latitude = input["latitude"].to_string();
            adb(
                commands,
                serial,
                &["emu", "geo", "fix", &longitude, &latitude],
                "location",
            )
            .await?
        }
        "clearLocation" => return Ok(()),
        "setPermission" => {
            permission(commands, serial, app, input).await?;
            return Ok(());
        }
        "openUrl" => {
            shell(
                commands,
                serial,
                &[
                    "am",
                    "start",
                    "-a",
                    "android.intent.action.VIEW",
                    "-d",
                    input["url"].as_str().unwrap_or_default(),
                ],
                "open url",
            )
            .await?
        }
        "launchApp" => {
            shell(
                commands,
                serial,
                &[
                    "monkey",
                    "-p",
                    app,
                    "-c",
                    "android.intent.category.LAUNCHER",
                    "1",
                ],
                "launch",
            )
            .await?
        }
        "terminateApp" => shell(commands, serial, &["am", "force-stop", app], "terminate").await?,
        _ => return Err(unsupported(kind)),
    };
    Ok(())
}

/// The ways a device can face, each a quarter on from the one before, as a phone counts
/// them. Android numbers them from the side its screen is built upright on, which for a
/// tablet can be the long one.
const ORIENTATIONS: [&str; 4] = [
    "portrait",
    "landscape_left",
    "portrait_upside_down",
    "landscape_right",
];
/// Where gravity pulls on an emulator turned to each of them, along its x, y and z.
const GRAVITY: [&str; 4] = ["0:9.81:0", "9.81:0:0", "0:-9.81:0", "-9.81:0:0"];

/// Whether the device's screen is built wider than it is tall.
async fn built_wide(commands: &dyn HubCommands, serial: &str) -> bool {
    static SIZE: LazyLock<Result<Regex, regex::Error>> =
        LazyLock::new(|| Regex::new(r"size: (\d+)x(\d+)"));
    let size = shell(commands, serial, &["wm", "size"], "orientation")
        .await
        .unwrap_or_default();
    SIZE.as_ref()
        .ok()
        .and_then(|pattern| pattern.captures_iter(&size).last())
        .is_some_and(|size| {
            size[1].parse::<u32>().unwrap_or(0) > size[2].parse::<u32>().unwrap_or(0)
        })
}

/// Which way the device faces, which its screen need not follow: an app can keep to one way,
/// and a phone's stays sideways as it goes on upside down. An emulator faces as gravity pulls
/// on it. A device on a cable says it only while it is held one way, as tern holds it once it
/// turned it.
async fn facing(commands: &dyn HubCommands, serial: &str) -> Option<&'static str> {
    let wide = built_wide(commands, serial);
    let quarter = async {
        if serial.starts_with("emulator-") {
            let read = ["emu", "sensor", "get", "acceleration"];
            pulled(&adb(commands, serial, &read, "orientation").await.ok()?)
        } else {
            let read = ["cmd", "window", "user-rotation"];
            let held = shell(commands, serial, &read, "orientation").await.ok()?;
            held.strip_prefix("lock ")?.trim().parse().ok()
        }
    };
    let (wide, quarter) = tokio::join!(wide, quarter);
    let quarter: usize = quarter?;
    ORIENTATIONS
        .get(if wide { (quarter + 1) % 4 } else { quarter })
        .filter(|_| quarter < ORIENTATIONS.len())
        .copied()
}

/// The quarter that gravity has an emulator turned to, from what its console says of it, such
/// as `acceleration = 0:9.81:0`. `None` for one that lies flat.
fn pulled(said: &str) -> Option<usize> {
    let mut axes = said.lines().next()?.rsplit('=').next()?.trim().split(':');
    let mut axis = || axes.next()?.trim().parse::<f64>().ok();
    let (x, y, z) = (axis()?, axis()?, axis()?);
    if z.abs() > x.abs().max(y.abs()) {
        return None;
    }
    Some(match (y.abs() >= x.abs(), y >= 0., x >= 0.) {
        (true, true, _) => 0,
        (false, _, true) => 1,
        (true, false, _) => 2,
        (false, _, false) => 3,
    })
}

async fn orientation(commands: &dyn HubCommands, serial: &str, value: &str) -> HostResult<()> {
    let wide = built_wide(commands, serial).await;
    let quarter = ORIENTATIONS
        .iter()
        .position(|orientation| *orientation == value)
        .unwrap_or(0);
    let quarter = if wide { (quarter + 3) % 4 } else { quarter };
    if serial.starts_with("emulator-") {
        shell(
            commands,
            serial,
            &["settings", "put", "system", "accelerometer_rotation", "1"],
            "orientation",
        )
        .await?;
        shell(
            commands,
            serial,
            &["cmd", "window", "user-rotation", "free"],
            "orientation",
        )
        .await?;
        adb(
            commands,
            serial,
            &["emu", "sensor", "set", "acceleration", GRAVITY[quarter]],
            "orientation",
        )
        .await?;
    } else {
        let rotation = ["0", "1", "2", "3"][quarter];
        shell(
            commands,
            serial,
            &["cmd", "window", "user-rotation", "lock", rotation],
            "orientation",
        )
        .await?;
    }
    Ok(())
}

async fn permission(
    commands: &dyn HubCommands,
    serial: &str,
    app: &str,
    input: &Value,
) -> HostResult<()> {
    let permissions: &[&str] = match input["permission"].as_str() {
        Some("camera") => &["CAMERA"],
        Some("microphone") => &["RECORD_AUDIO"],
        Some("photos") => &["READ_MEDIA_IMAGES", "READ_EXTERNAL_STORAGE"],
        Some("contacts") => &["READ_CONTACTS", "WRITE_CONTACTS"],
        Some("calendar") => &["READ_CALENDAR", "WRITE_CALENDAR"],
        Some("location") => &["ACCESS_FINE_LOCATION", "ACCESS_COARSE_LOCATION"],
        Some("notifications") => &["POST_NOTIFICATIONS"],
        Some("motion") => &["ACTIVITY_RECOGNITION"],
        _ => return Err(unsupported("permission")),
    };
    let verb = if input["decision"] == "grant" {
        "grant"
    } else {
        "revoke"
    };
    let mut first_error = None;
    let mut applied = false;
    for permission in permissions {
        let permission = format!("android.permission.{permission}");
        match shell(
            commands,
            serial,
            &["pm", verb, app, &permission],
            "permission",
        )
        .await
        {
            Ok(_) => applied = true,
            Err(error) => {
                first_error.get_or_insert(error);
            }
        }
    }
    if applied {
        Ok(())
    } else {
        first_error.map_or(Ok(()), Err)
    }
}

fn unsupported(operation: &str) -> Value {
    json!({ "_tag": "DeviceActionUnavailableError", "operation": operation, "platform": "android", "reason": "unsupported" })
}

#[cfg(test)]
mod tests;
