//! The toolkits use the native device service's per-thread claims and scoped launchers.
use base64::{Engine, engine::general_purpose::STANDARD};
use serde_json::{Value, json};
use tern_server_devices::Request;
use tern_server_wire::{Answer, encoding::base64url};

use super::{AgentTools, Caller, ToolResult, text};

const DISABLED: &str = "Device support is off. Ask the user to enable it in the Device panel before installing or starting device tools.";
const ACCESS: &str = "Agent device access is turned off for this environment. Ask the user to turn on the Device hub and Agent device access in Settings > Integrations > Devices. It applies when the agent session next starts, such as in a new thread.";

impl AgentTools<'_> {
    pub(crate) async fn device(&self, name: &str, input: &Value) -> ToolResult {
        let Caller::Thread(caller) = &self.caller else {
            return Err("This tool requires a thread.".to_owned());
        };
        let write = matches!(name, "device_open" | "device_close");
        let shell = if write {
            self.caller_shell(true).await?
        } else {
            Value::Null
        };
        if !caller.device {
            return Err(ACCESS.to_owned());
        }
        let thread = caller.thread_id.as_str();
        let state = if matches!(name, "device_list" | "device_open") {
            self.device_request("device.list", json!({}), None).await?;
            self.devices.agent_snapshot()
        } else {
            self.devices.agent_snapshot()
        };
        if matches!(name, "device_list" | "device_open") && state["hostStatus"] == "disabled" {
            return Err(DISABLED.to_owned());
        }
        let host = host_id(&state, input["hostId"].as_str())?;
        let on_host = |value: &Value| host.is_none_or(|host| value["hostId"] == host);
        let sessions = array(&state, "sessions")
            .iter()
            .filter(|claim| claim["threadId"] == thread);
        let requested = input["deviceId"].as_str();
        let session =
            if name == "device_screenshot" || name == "device_close" && requested.is_some() {
                select_session(sessions.clone(), host, requested)?
            } else {
                None
            };
        match name {
            "device_list" => {
                let hosts = array(&state, "hosts")
                    .iter()
                    .filter(|candidate| host.is_none_or(|host| candidate["id"] == host))
                    .collect::<Vec<_>>();
                let devices = array(&state, "devices")
                    .iter()
                    .filter(|value| on_host(value))
                    .collect::<Vec<_>>();
                let statuses = state["hostStatuses"]
                    .as_object()
                    .into_iter()
                    .flatten()
                    .filter(|(id, _)| host.is_none_or(|host| *id == host))
                    .map(|(id, status)| (id.clone(), status.clone()))
                    .collect::<serde_json::Map<_, _>>();
                let open = sessions
                    .filter(|claim| on_host(claim))
                    .map(|claim| json!({"hostId": claim["hostId"], "deviceId": claim["deviceId"]}))
                    .collect::<Vec<_>>();
                Ok(
                    json!({"hostStatuses": statuses, "hosts": hosts, "devices": devices, "open": open}),
                )
            }
            "device_open" => {
                let device = pick_device(&state, host, requested, input["platform"].as_str())?;
                let host = text(device, "hostId");
                if !self.devices.agent_ready(host).await.map_err(failed)? {
                    return Err("Agent device access requires enabled device support, agent access, and an available simulator platform on this host.".to_owned());
                }
                let project;
                let root = if let Some(root) = shell["worktreePath"].as_str() {
                    Some(root)
                } else {
                    project = self.project(text(&shell, "projectId")).await.ok();
                    project
                        .as_ref()
                        .and_then(|project| project["workspaceRoot"].as_str())
                };
                let claim = self.device_request("device.open", json!({
                    "threadId": thread, "hostId": host, "deviceId": device["id"], "platform": device["platform"]
                }), root).await?;
                let host = text(&claim, "hostId");
                let id = text(&claim, "deviceId");
                let after = self.devices.agent_snapshot();
                let device = array(&after, "devices")
                    .iter()
                    .find(|device| device["hostId"] == host && device["id"] == id)
                    .unwrap_or(device);
                let target = self
                    .devices
                    .agent_target(thread, host, id)
                    .await
                    .map_err(failed)?;
                let iso = device["platform"] == "ios";
                let mut args = target.agent_device_id.as_ref().map_or_else(Vec::new, |id| {
                    vec![
                        "--platform".to_owned(),
                        if iso { "ios" } else { "android" }.to_owned(),
                        if iso { "--udid" } else { "--serial" }.to_owned(),
                        id.clone(),
                    ]
                });
                args.extend(
                    target
                        .args
                        .iter()
                        .map(|arg| arg.to_string_lossy().into_owned()),
                );
                let launcher = self.devices.agent_launcher(thread, host, id).await.map_err(failed)?
                    .and_then(|path| path.into_os_string().into_string().ok())
                    .ok_or_else(|| "The device was closed while device_open was preparing it. Call device_open again only if you still need it.".to_owned())?;
                let host = array(&after, "hosts")
                    .iter()
                    .find(|candidate| candidate["id"] == host)
                    .unwrap_or(&Value::Null);
                let guide = quick_start(
                    device,
                    &launcher,
                    text(host, "kind"),
                    target
                        .install_directory
                        .as_deref()
                        .and_then(std::path::Path::to_str),
                );
                Ok(
                    json!({"device": device, "agentDevice": {"command": launcher, "targetArgs": args, "session": target.session}, "quickStart": guide}),
                )
            }
            "device_close" => {
                let mut close = json!({"threadId": thread});
                if let Some(id) = session.and_then(|claim| claim["hostId"].as_str()).or(host) {
                    close["hostId"] = json!(id);
                }
                for field in ["deviceId", "shutdown"] {
                    if let Some(value) = input.get(field) {
                        close[field] = value.clone();
                    }
                }
                self.device_request("device.close", close, None).await?;
                Ok(json!({}))
            }
            _ => {
                let session =
                    session.ok_or_else(|| {
                        requested.map_or_else(
                    || "No device is open in this thread. Call device_open first.".to_owned(),
                    |id| format!("Device {id} is not open in this thread. Call device_open first."),
                )
                    })?;
                self.devices
                    .agent_screenshot(thread, text(session, "hostId"), text(session, "deviceId"))
                    .await
                    .map_err(failed)
            }
        }
    }

    async fn device_request(&self, method: &str, args: Value, root: Option<&str>) -> ToolResult {
        let request = Request::decode(method, Some(args))
            .map_err(|_| "Invalid MCP device request.".to_owned())?;
        match self.devices.call_agent(request, root).await {
            Answer::Exit(value) => value.map_err(failed),
            Answer::Defect(message) => Err(message),
        }
    }
}

fn failed(error: Value) -> String {
    error["message"]
        .as_str()
        .unwrap_or("The device service could not complete the request.")
        .to_owned()
}

fn array<'a>(state: &'a Value, field: &str) -> &'a [Value] {
    state[field]
        .as_array()
        .map(Vec::as_slice)
        .unwrap_or_default()
}

fn host_id<'a>(state: &'a Value, selector: Option<&str>) -> Result<Option<&'a str>, String> {
    let Some(selector) = selector.filter(|name| !name.is_empty()) else {
        return Ok(None);
    };
    let hosts = array(state, "hosts");
    if let Some(host) = hosts.iter().find(|host| host["id"] == selector) {
        return Ok(host["id"].as_str());
    }
    let labels = hosts
        .iter()
        .filter(|host| text(host, "label").to_lowercase() == selector.to_lowercase())
        .collect::<Vec<_>>();
    if let [host] = labels.as_slice() {
        return Ok(host["id"].as_str());
    }
    let known = |hosts: &[&Value]| {
        hosts
            .iter()
            .take(10)
            .map(|host| format!("{} ({})", text(host, "label"), text(host, "id")))
            .collect::<Vec<_>>()
            .join(", ")
    };
    if labels.is_empty() {
        let listed = known(&hosts.iter().collect::<Vec<_>>());
        Err(format!(
            "No device host {selector}. Known hosts: {}.",
            if listed.is_empty() { "none" } else { &listed }
        ))
    } else {
        Err(format!(
            "Several device hosts are named {selector}; pass one id: {}.",
            known(&labels)
        ))
    }
}

fn select_session<'a>(
    sessions: impl Iterator<Item = &'a Value>,
    host: Option<&str>,
    device: Option<&str>,
) -> Result<Option<&'a Value>, String> {
    let matches = sessions
        .filter(|claim| device.is_none_or(|device| claim["deviceId"] == device))
        .collect::<Vec<_>>();
    let selected = matches
        .iter()
        .copied()
        .rev()
        .find(|claim| host.is_none_or(|host| claim["hostId"] == host));
    if let Some(device) = device {
        if matches.len() > 1 && host.is_none() {
            return Err(format!(
                "Device {device} is open on more than one host. Pass hostId."
            ));
        }
        if selected.is_none() && !matches.is_empty() {
            return Err(format!(
                "Device {device} is open on another host; pass its hostId."
            ));
        }
    }
    Ok(selected)
}

fn pick_device<'a>(
    state: &'a Value,
    host: Option<&str>,
    device: Option<&str>,
    platform: Option<&str>,
) -> Result<&'a Value, String> {
    let devices = array(state, "devices");
    if let Some(id) = device {
        let candidates = devices
            .iter()
            .filter(|device| device["id"] == id && host.is_none_or(|host| device["hostId"] == host))
            .collect::<Vec<_>>();
        return match candidates.as_slice() {
            [device] => Ok(device),
            [] => Err(format!(
                "No device {id} on {}. Call device_list for current ids.",
                host.unwrap_or("any host")
            )),
            _ => Err(format!(
                "Device {id} is on more than one host. Pass hostId."
            )),
        };
    }
    let host = host.unwrap_or("local");
    let candidates = devices
        .iter()
        .filter(|device| {
            device["hostId"] == host
                && platform.is_none_or(|platform| device["platform"] == platform)
        })
        .collect::<Vec<_>>();
    let status = &state["hostStatuses"][host];
    let Some(&first) = candidates.first() else {
        if status["status"] == "failed"
            && let Some(detail) = status["detail"].as_str()
        {
            return Err(detail.to_owned());
        }
        return Err(platform.map_or_else(
            || "No simulators or emulators were found. Call device_list to see why.".to_owned(),
            |platform| {
                format!(
                    "No {platform} devices were found on host {host}. Call device_list to see why."
                )
            },
        ));
    };
    if platform.is_none()
        && candidates
            .iter()
            .any(|device| device["platform"] != first["platform"])
    {
        return Err(
            "Both iOS and Android devices are available; pass platform or deviceId.".to_owned(),
        );
    }
    Ok(candidates
        .into_iter()
        .find(|device| device["booted"] == true)
        .unwrap_or(first))
}

fn quick_start(device: &Value, path: &str, host: &str, install: Option<&str>) -> String {
    let exe = if path
        .bytes()
        .all(|byte| byte.is_ascii_alphanumeric() || b"_./:-".contains(&byte))
    {
        path.to_owned()
    } else {
        format!("'{}'", path.replace('\'', "'\"'\"'"))
    };
    let ios = device["platform"] == "ios";
    let density = if ios {
        "iOS saves 1x points. Add --pixel-density <n> (3 on most iPhones) for device resolution, "
    } else {
        ""
    };
    let mut lines = vec![
        format!("The user is watching {} ({}) in the Device panel.", text(device, "name"), text(device, "version")),
        format!("Drive it with {exe}. It is bound to this device and session, so it needs no --platform, --udid, --serial, --config or --session flags. Use this exact path because login shells may reset PATH."),
        "Run open <bundle-or-package-id> (apps lists them) before snapshots, CLI screenshots or input. It starts the session they need. Use device_screenshot just to look.".to_owned(),
        format!("  {exe} open <bundle-or-package-id> --relaunch  # restarts the app. Expo dev clients use their Metro, and --metro-port <port> picks it"),
        format!("  {exe} open <bundle-or-package-id> <deep-link-url>"),
        format!("  {exe} snapshot -i  # accessibility tree with @eN refs"),
        format!("  {exe} press @e3 --settle"),
        format!("  {exe} fill @e5 \"text\" --settle"),
        format!("  {exe} alert accept"),
        format!("  {exe} settings appearance dark  # also text-size, permission grant <name>"),
        format!("  {exe} screenshot /tmp/shot.png  # {density}or call device_screenshot to look"),
        format!("  {exe} record start --scope device /tmp/run.mp4  # then record stop"),
        format!("  {exe} install <app> <path-to-.app-or-.apk>"),
        format!("Prefer snapshot refs over coordinates. Run {exe} help <command> for flags and {exe} help workflow for guides."),
        "Use this launcher for every UI action and screenshot so the user can watch. simctl, idb, adb and ssh still serve builds, installs, code sync, Metro, port forwards, logs and test runners.".to_owned(),
        "Each device_open returns its own command. Opening another device does not retarget it. The command is removed when the device closes or tern restarts. If it is missing, call device_open again.".to_owned(),
    ];
    lines.push(match host {
        "eas" => "This Expo Simulators session bills the Expo account per minute until it stops. Call device_close with shutdown: true when finished. It starts with no apps installed. Use install-from-source <url> for a URL (iOS needs a .tar.gz containing a .app) or install to upload a local build.".to_owned(),
        "simlock" if device["physical"] == true => "This is a physical device leased from a Simlock pool. Simlock removes apps installed since enrollment (on iPhone, App Store and TestFlight apps stay) and leaves other data, including keychain items. Call device_close with shutdown: true when finished.".to_owned(),
        "simlock" => "This simulator is leased from a Simlock pool. It returns to the pool wiped when its lease ends. Call device_close with shutdown: true when finished. It starts with no apps installed.".to_owned(),
        _ if ios => "First use builds an XCTest runner and can take a couple of minutes. Later commands are fast.".to_owned(),
        _ => "The Android snapshot helper installs itself on first use.".to_owned(),
    });
    if host == "simlock"
        && let Some(install) = install
    {
        lines.push(format!(
            "agent-device accepts install for this lease only when run from {install}."
        ));
    }
    lines.join("\n")
}

pub(crate) fn image(shot: Value) -> Value {
    let Some(png) = base64url(text(&shot, "png")).filter(|bytes| bytes.len() >= 24) else {
        return super::tool_result(Err("Device screenshot failed.".to_owned()));
    };
    let dimension =
        |start| u32::from_be_bytes(png[start..start + 4].try_into().expect("PNG dimension"));
    let image = json!({"type": "image", "data": STANDARD.encode(&png), "mimeType": "image/png"});
    let meta = json!({"device": shot["device"], "screenshot": {
        "mimeType": "image/png", "width": dimension(16), "height": dimension(20)
    }});
    json!({"content": [{"type": "text", "text": meta.to_string()}, image], "structuredContent": meta, "isError": false})
}
