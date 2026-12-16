//! HTTP operations the local and SSH hosts delegate to expo-device-hub.

mod discovery;
#[cfg(test)]
mod tests;

use std::collections::HashMap;
use std::sync::{Arc, LazyLock};
use std::time::Duration;

use base64::Engine as _;
use bytes::Bytes;
use futures_util::future::BoxFuture;
use hyper::header::{self, HeaderValue};
use hyper::{Method, Request};
use regex::Regex;
use serde::Deserialize;
use serde_json::{Value, json};
use tern_protocol::device::DevicePlatform;

use super::{ClientTransport, HubEndpoint, HubQuery, body_bytes, client, empty, full};
use crate::Device;
use crate::host::{HostResult, operation};

const DEFAULT_TIMEOUT: Duration = Duration::from_secs(15);
const BOOT_TIMEOUT: Duration = Duration::from_secs(180);
const SCREENSHOT_TIMEOUT: Duration = Duration::from_secs(20);
const LIST_TIMEOUT: Duration = Duration::from_secs(40);
const ANDROID_SHUTDOWN_TIMEOUT: Duration = Duration::from_secs(45);
const ADB_TIMEOUT: Duration = Duration::from_secs(10);
const SIMCTL_TIMEOUT: Duration = Duration::from_secs(10);
const SIMCTL_POLL: Duration = Duration::from_millis(500);
/// How long a shutdown the hub did not answer has to show in simctl. serve-sim retires
/// the device's session and then runs `simctl shutdown`, which marks it Shutting Down
/// at once; on a busy Mac the retiring alone can take seconds.
const IOS_SHUTDOWN_SETTLE: Duration = Duration::from_secs(15);
const MAX_JSON: usize = 8 * 1024 * 1024;
const MAX_SCREENSHOT: usize = 64 * 1024 * 1024;
const DEFAULT_DISPLAY_SCREENSHOT: &str = r#"f=$(mktemp -t tern-screenshot) || exit 1
trap 'rm -f "$f"' 0
xcrun simctl io "$1" screenshot --type=png "$f" >/dev/null && base64 -i "$f""#;

pub struct ProcessLimits {
    pub timeout: Duration,
    pub max_output_bytes: usize,
}

pub struct ProcessOutput {
    pub stdout: String,
    pub stderr: String,
    pub code: i32,
}

/// The host runs the same tools through its bounded local process or SSH transport.
pub trait HubCommands: Send + Sync {
    fn run<'a>(
        &'a self,
        program: &'a str,
        args: &'a [&'a str],
        limits: ProcessLimits,
    ) -> BoxFuture<'a, std::io::Result<ProcessOutput>>;

    /// Runs `program` with `input` on its standard input. Hosts that cannot feed a
    /// command's input say so instead of running it without.
    fn run_with_input<'a>(
        &'a self,
        program: &'a str,
        args: &'a [&'a str],
        input: &'a [u8],
        limits: ProcessLimits,
    ) -> BoxFuture<'a, std::io::Result<ProcessOutput>> {
        let _ = (program, args, input, limits);
        Box::pin(async { Err(std::io::ErrorKind::Unsupported.into()) })
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub struct Discovery {
    pub ios: bool,
    pub android: bool,
    /// Phones need adb alone. AVD discovery also needs emulator tooling.
    pub avds: bool,
}

#[derive(Deserialize)]
struct HubWarning {
    message: String,
    #[serde(default)]
    error: Option<String>,
}

#[derive(Deserialize)]
struct ActionResult {
    ok: bool,
    id: Option<String>,
    serial: Option<String>,
    error: Option<String>,
    #[serde(default)]
    errors: Vec<HubWarning>,
}

enum TransferError {
    TimedOut,
    Status(u16),
    Unavailable,
}

impl TransferError {
    fn as_device(&self, action: &str) -> Value {
        match self {
            Self::TimedOut => {
                operation(action, "request_failed", json!("The device hub timed out."))
            }
            Self::Status(status) => operation(
                action,
                "request_failed",
                json!(format!("Hub returned HTTP {status}.")),
            ),
            Self::Unavailable => operation(
                action,
                "request_failed",
                json!("The device hub did not answer."),
            ),
        }
    }
}

pub struct HubOperations {
    host_id: String,
    endpoint: HubEndpoint,
    commands: Arc<dyn HubCommands>,
    discovery: Discovery,
    transport: ClientTransport,
    ios_shutdown_settle: Duration,
}

impl HubOperations {
    pub fn new(
        host_id: String,
        endpoint: HubEndpoint,
        commands: Arc<dyn HubCommands>,
        discovery: Discovery,
    ) -> Self {
        Self {
            host_id,
            endpoint,
            commands,
            discovery,
            transport: client(),
            ios_shutdown_settle: IOS_SHUTDOWN_SETTLE,
        }
    }

    async fn run(
        &self,
        program: &str,
        args: &[&str],
        timeout: Duration,
        max_output_bytes: usize,
    ) -> Option<ProcessOutput> {
        tokio::time::timeout(
            timeout,
            self.commands.run(
                program,
                args,
                ProcessLimits {
                    timeout,
                    max_output_bytes,
                },
            ),
        )
        .await
        .ok()?
        .ok()
    }

    async fn fetch(
        &self,
        method: Method,
        path: &str,
        query: &HubQuery,
        payload: Option<Value>,
        timeout: Duration,
        max_bytes: usize,
    ) -> Result<Bytes, TransferError> {
        let route = self
            .endpoint
            .route(path, query)
            .ok_or(TransferError::Unavailable)?;
        let mut request = Request::new(
            payload
                .as_ref()
                .map_or_else(empty, |value| full(Bytes::from(value.to_string()))),
        );
        *request.method_mut() = method;
        *request.uri_mut() = route.uri;
        *request.headers_mut() = route.headers;
        if payload.is_some() {
            request.headers_mut().insert(
                header::CONTENT_TYPE,
                HeaderValue::from_static("application/json"),
            );
        }
        tokio::time::timeout(timeout, async {
            let response = self
                .transport
                .request(request)
                .await
                .map_err(|_| TransferError::Unavailable)?;
            if !response.status().is_success() {
                return Err(TransferError::Status(response.status().as_u16()));
            }
            body_bytes(response.into_body(), max_bytes)
                .await
                .map_err(|_| TransferError::Unavailable)
        })
        .await
        .map_err(|_| TransferError::TimedOut)?
    }

    async fn post(
        &self,
        path: &str,
        payload: Value,
        action: &str,
        timeout: Duration,
    ) -> HostResult<(ActionResult, Value)> {
        let body = self
            .fetch(
                Method::POST,
                path,
                &HubQuery::default(),
                Some(payload),
                timeout,
                MAX_JSON,
            )
            .await
            .map_err(|error| error.as_device(action))?;
        action_result(&body).ok_or_else(|| invalid_body(action))
    }

    pub async fn boot(&self, device: &Device) -> HostResult<String> {
        let (result, cause) = self
            .post(
                "/api/devices/boot",
                json!({
                    "platform": device.platform, "id": device.id, "name": device.name
                }),
                "boot",
                BOOT_TIMEOUT,
            )
            .await?;
        if !result.ok {
            let diagnostics = result
                .error
                .iter()
                .map(String::as_str)
                .chain(
                    result
                        .errors
                        .iter()
                        .flat_map(|error| [Some(error.message.as_str()), error.error.as_deref()])
                        .flatten(),
                )
                .filter(|text| !text.trim().is_empty())
                .collect::<Vec<_>>()
                .join("\n\n");
            let reason = boot_reason(&diagnostics);
            let mut error = json!({
                "_tag": "DeviceBootError", "hostId": self.host_id, "deviceId": device.id, "reason": reason, "cause": cause,
            });
            if !diagnostics.is_empty() {
                error["diagnostics"] = json!(bound(&diagnostics));
            }
            return Err(error);
        }
        if device.platform == DevicePlatform::Ios {
            self.attach_ios(&device.id).await?;
        }
        Ok(result
            .serial
            .or(result.id)
            .unwrap_or_else(|| device.id.clone()))
    }

    pub async fn attach(&self, device: &Device) -> HostResult<()> {
        if device.platform == DevicePlatform::Ios {
            self.attach_ios(&device.id).await?;
        }
        Ok(())
    }

    async fn attach_ios(&self, id: &str) -> HostResult<()> {
        // The grid start attaches the helper even for an already booted simulator.
        let (result, cause) = self
            .post(
                "/vendor/serve-sim/grid/api/start",
                json!({ "udid": id }),
                "attach stream",
                BOOT_TIMEOUT,
            )
            .await?;
        if !result.ok {
            return Err(operation("attach stream", "hub_rejected", cause));
        }
        Ok(())
    }

    pub async fn shutdown(&self, id: &str, platform: DevicePlatform) -> HostResult<()> {
        let (path, payload, timeout) = match platform {
            DevicePlatform::Ios => (
                "/vendor/serve-sim/grid/api/shutdown",
                json!({ "udid": id }),
                DEFAULT_TIMEOUT,
            ),
            DevicePlatform::Android => (
                "/api/devices/shutdown",
                json!({ "platform": platform, "id": id }),
                ANDROID_SHUTDOWN_TIMEOUT,
            ),
        };
        let response = self
            .fetch(
                Method::POST,
                path,
                &HubQuery::default(),
                Some(payload),
                timeout,
                MAX_JSON,
            )
            .await;
        // Whether the hub finished its work. Without an answer, serve-sim may still be
        // running `simctl shutdown` (it keeps going when the connection drops).
        let (error, answered) = match response {
            Ok(body) => match action_result(&body) {
                Some((result, _)) if result.ok => return Ok(()),
                Some((_, cause)) => (operation("shutdown", "hub_rejected", cause), true),
                None => (invalid_body("shutdown"), false),
            },
            Err(error @ TransferError::Status(_)) => (error.as_device("shutdown"), true),
            Err(error) => (error.as_device("shutdown"), false),
        };
        let off = match platform {
            DevicePlatform::Ios => {
                let settle = if answered {
                    Duration::ZERO
                } else {
                    self.ios_shutdown_settle
                };
                self.simulator_off(id, settle).await
            }
            DevicePlatform::Android => {
                let emulator = id.strip_prefix("emulator-").is_some_and(|number| {
                    !number.is_empty() && number.bytes().all(|byte| byte.is_ascii_digit())
                });
                emulator
                    && self
                        .run("adb", &["devices"], ADB_TIMEOUT, MAX_JSON)
                        .await
                        .is_some_and(|output| {
                            output.code == 0
                                && !output
                                    .stdout
                                    .lines()
                                    .any(|line| line.split_whitespace().next() == Some(id))
                        })
            }
        };
        if off { Ok(()) } else { Err(error) }
    }

    /// Whether simctl reports the simulator off or turning off, asked again until `settle`
    /// has passed. It asks simctl itself, since the hub that lost the request may be gone.
    async fn simulator_off(&self, id: &str, settle: Duration) -> bool {
        let deadline = tokio::time::Instant::now() + settle;
        loop {
            if self
                .simulator_state(id)
                .await
                .is_some_and(|state| matches!(state.as_str(), "Shutdown" | "Shutting Down"))
            {
                return true;
            }
            if tokio::time::Instant::now() >= deadline {
                return false;
            }
            tokio::time::sleep(SIMCTL_POLL).await;
        }
    }

    async fn simulator_state(&self, id: &str) -> Option<String> {
        #[derive(Deserialize)]
        struct Listed {
            devices: HashMap<String, Vec<Simulator>>,
        }
        #[derive(Deserialize)]
        struct Simulator {
            udid: String,
            state: String,
        }
        let output = self
            .run(
                "xcrun",
                &["simctl", "list", "devices", "-j"],
                SIMCTL_TIMEOUT,
                MAX_JSON,
            )
            .await
            .filter(|output| output.code == 0)?;
        serde_json::from_str::<Listed>(&output.stdout)
            .ok()?
            .devices
            .into_values()
            .flatten()
            .find(|simulator| simulator.udid.eq_ignore_ascii_case(id))
            .map(|simulator| simulator.state)
    }

    pub async fn screenshot(&self, device: &Device) -> HostResult<Bytes> {
        let path = match device.platform {
            DevicePlatform::Ios => "/vendor/serve-sim/api/screenshot",
            DevicePlatform::Android => "/vendor/serve-emu/api/screenshot",
        };
        match self
            .fetch(
                Method::POST,
                path,
                &HubQuery::for_device(&device.id),
                None,
                SCREENSHOT_TIMEOUT,
                MAX_SCREENSHOT,
            )
            .await
        {
            Ok(bytes) => Ok(bytes),
            Err(TransferError::Status(_))
                if device.platform == DevicePlatform::Ios && xcode26(&device.version) =>
            {
                let output = self
                    .run(
                        "sh",
                        &["-c", DEFAULT_DISPLAY_SCREENSHOT, "sh", &device.id],
                        SCREENSHOT_TIMEOUT,
                        MAX_SCREENSHOT * 2,
                    )
                    .await;
                match output {
                    Some(output) if output.code == 0 => base64::engine::general_purpose::STANDARD
                        .decode(output.stdout.trim())
                        .map(Bytes::from)
                        .map_err(|_| invalid_body("screenshot")),
                    Some(output) => {
                        let mut error = operation(
                            "screenshot",
                            "command_failed",
                            json!(bound(output.stderr.trim())),
                        );
                        error["exitCode"] = json!(output.code);
                        Err(error)
                    }
                    None => Err(operation(
                        "screenshot",
                        "command_failed",
                        json!("The screenshot command did not finish."),
                    )),
                }
            }
            Err(TransferError::Status(status)) => Err(operation(
                "screenshot",
                "hub_rejected",
                json!(format!("Hub returned HTTP {status}.")),
            )),
            Err(error) => Err(error.as_device("screenshot")),
        }
    }
}

/// The hub's answer to an action, with the JSON it came in for the error's cause.
fn action_result(body: &[u8]) -> Option<(ActionResult, Value)> {
    let value: Value = serde_json::from_slice(body).ok()?;
    let decoded = serde_json::from_value(value.clone()).ok()?;
    Some((decoded, value))
}

fn invalid_body(action: &str) -> Value {
    operation(
        action,
        "request_failed",
        json!("The device hub returned an invalid response."),
    )
}

fn lines(text: &str) -> impl Iterator<Item = &str> {
    text.lines().map(str::trim).filter(|line| !line.is_empty())
}

fn bound(text: &str) -> String {
    if text.encode_utf16().count() <= 2000 {
        return text.to_owned();
    }
    let end = text
        .char_indices()
        .scan(0, |units, (index, ch)| {
            *units += ch.len_utf16();
            Some((index, *units))
        })
        .find(|(_, units)| *units > 1999)
        .map_or(text.len(), |(index, _)| index);
    format!("{}…", &text[..end])
}

fn boot_reason(diagnostics: &str) -> &'static str {
    static DISK: LazyLock<Result<Regex, regex::Error>> = LazyLock::new(|| {
        Regex::new(r"(?i)insufficient.*(?:disk|space)|not enough.*(?:disk|space)|no space left")
    });
    static TIMEOUT: LazyLock<Result<Regex, regex::Error>> =
        LazyLock::new(|| Regex::new(r"(?i)timed? out|timeout"));
    if DISK
        .as_ref()
        .is_ok_and(|pattern| pattern.is_match(diagnostics))
    {
        "disk_space"
    } else if TIMEOUT
        .as_ref()
        .is_ok_and(|pattern| pattern.is_match(diagnostics))
    {
        "timeout"
    } else {
        "launch_failed"
    }
}

fn xcode26(version: &str) -> bool {
    version
        .strip_prefix("iOS ")
        .and_then(|text| text.split(|ch: char| !ch.is_ascii_digit()).next())
        .and_then(|major| major.parse::<u32>().ok())
        .is_some_and(|major| major <= 26)
}
