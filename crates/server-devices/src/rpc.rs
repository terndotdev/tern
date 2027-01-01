use std::sync::Arc;

use futures_util::future::BoxFuture;
use serde_json::{Map, Value, json};
use tern_protocol::device::DevicePlatform;
use tern_server_wire::Answer;
use tern_server_wire::schema::{Field, Kind, Stage, encode_struct, optional, required};

use crate::host::{DeviceTool, HostKind, HostResult};
use crate::local::ios::is_language;
use crate::{DeviceService, LOCAL_HOST_ID, enabled};

const HOST_ID: Field = optional("hostId", Kind::Trimmed { max: Some(128) });
const DEVICE_ID: Field = required("deviceId", Kind::Trimmed { max: Some(256) });
const THREAD_ID: Field = required("threadId", Kind::Trimmed { max: None });
const PLATFORM: Field = required("platform", Kind::Literal(&["ios", "android"]));
const TARGET: &[Field] = &[HOST_ID, DEVICE_ID];

#[derive(Clone, Copy)]
enum Method {
    Configure,
    List,
    Open,
    Close,
    Shutdown,
    Detail,
    Action,
}

pub struct Request {
    method: Method,
    input: Value,
}

impl Request {
    /// The same validation the bridge applies before invoking a device request.
    pub fn decode(method: &str, input: Option<Value>) -> Result<Self, Answer> {
        let payload = input.unwrap_or(Value::Null);
        let method_kind = match method {
            "device.configure" => Method::Configure,
            "device.list" => Method::List,
            "device.open" => Method::Open,
            "device.close" => Method::Close,
            "device.shutdown" => Method::Shutdown,
            "device.detail" => Method::Detail,
            "device.action" => Method::Action,
            _ => return Err(invalid(method)),
        };
        let fields: &[Field] = match method_kind {
            Method::Configure => &[
                optional("enabled", Kind::Boolean),
                optional("agentAccessEnabled", Kind::Boolean),
                optional("onboardingCompleted", Kind::Boolean),
            ],
            Method::List => &[
                optional("inspectOnly", Kind::Boolean),
                optional("updateTool", Kind::Literal(&["hub", "agent"])),
                optional("retryHostId", Kind::Trimmed { max: Some(128) }),
            ],
            Method::Open => &[
                HOST_ID,
                DEVICE_ID,
                THREAD_ID,
                PLATFORM,
                optional("boot", Kind::Boolean),
            ],
            Method::Close => &[
                HOST_ID,
                THREAD_ID,
                optional("deviceId", Kind::Trimmed { max: Some(256) }),
                optional("shutdown", Kind::Boolean),
            ],
            Method::Shutdown => &[HOST_ID, DEVICE_ID, PLATFORM],
            Method::Detail => TARGET,
            Method::Action => {
                let input = action(&payload).ok_or_else(|| invalid(method))?;
                return Ok(Self {
                    method: method_kind,
                    input,
                });
            }
        };
        let input = fields_from(fields, &payload).ok_or_else(|| invalid(method))?;
        Ok(Self {
            method: method_kind,
            input: Value::Object(input),
        })
    }

    pub fn workspace_thread(&self) -> Option<&str> {
        matches!(self.method, Method::Open)
            .then(|| self.input["threadId"].as_str())
            .flatten()
    }

    fn host_id(&self) -> Option<&str> {
        self.input["hostId"].as_str()
    }

    fn required(&self, key: &str) -> HostResult<&str> {
        self.input[key].as_str().ok_or_else(|| {
            crate::operation(
                "device",
                "invalid_request",
                json!(format!(
                    "Missing {key}. Check the device request and retry."
                )),
            )
        })
    }

    fn platform(&self) -> HostResult<DevicePlatform> {
        match self.required("platform")? {
            "android" => Ok(DevicePlatform::Android),
            "ios" => Ok(DevicePlatform::Ios),
            _ => Err(crate::operation(
                "device",
                "invalid_request",
                json!("Choose Android or iOS and retry."),
            )),
        }
    }
}

fn invalid(method: &str) -> Answer {
    Answer::Defect(format!("{method} payload does not match its schema"))
}

impl DeviceService {
    pub fn call<'a>(
        self: &'a Arc<Self>,
        request: Request,
        workspace_root: Option<&'a str>,
    ) -> BoxFuture<'a, Answer> {
        Box::pin(self.call_with_access(request, workspace_root, false))
    }

    pub fn call_agent<'a>(
        self: &'a Arc<Self>,
        request: Request,
        workspace_root: Option<&'a str>,
    ) -> BoxFuture<'a, Answer> {
        Box::pin(self.call_with_access(request, workspace_root, true))
    }

    async fn call_with_access(
        self: &Arc<Self>,
        request: Request,
        workspace_root: Option<&str>,
        agent: bool,
    ) -> Answer {
        let guard = self.lifecycle.clone().lock_owned().await;
        if !self
            .shutting_down
            .load(std::sync::atomic::Ordering::Acquire)
            && let Err(error) = self.sync_config().await
        {
            return Answer::Exit(Err(error));
        }
        if agent
            && matches!(request.method, Method::Open)
            && let Err(error) = self.check_agent_access()
        {
            return Answer::Exit(Err(error));
        }
        let cloud_open = matches!(request.method, Method::Open)
            && request.host_id().is_some_and(|id| {
                self.host(id).is_ok_and(|(summary, _)| {
                    matches!(summary.kind, HostKind::Eas | HostKind::Simlock)
                })
            });
        // Complete settings writes, claim cleanup and cloud allocations after a client
        // disconnects so a provider allocation always has a claim or a cleanup record.
        if matches!(
            request.method,
            Method::Configure | Method::Close | Method::Shutdown
        ) || cloud_open
        {
            let service = self.clone();
            let workspace_root = workspace_root.map(str::to_owned);
            let result = tokio::spawn(async move {
                let _guard = guard;
                service.dispatch(request, workspace_root.as_deref()).await
            })
            .await;
            return match result {
                Ok(answer) => Answer::Exit(answer),
                Err(_) => {
                    Answer::Defect("the device request stopped before it could finish".into())
                }
            };
        }
        let _lifecycle = guard;
        Answer::Exit(self.dispatch(request, workspace_root).await)
    }

    async fn dispatch(&self, request: Request, workspace_root: Option<&str>) -> HostResult<Value> {
        if self
            .shutting_down
            .load(std::sync::atomic::Ordering::Acquire)
        {
            return Err(serde_json::json!({
                "_tag": "DeviceHostUnavailableError", "hostId": LOCAL_HOST_ID,
                "reason": "The device service is stopping.",
            }));
        }
        let host = request.host_id().unwrap_or(LOCAL_HOST_ID);
        match request.method {
            Method::Configure => self.configure(&request.input).await?,
            Method::List => self.device_list(&request.input).await?,
            Method::Open => {
                let session = self
                    .open(
                        host,
                        request.required("deviceId")?,
                        request.platform()?,
                        request.required("threadId")?,
                        request.input["boot"] != false,
                        workspace_root,
                    )
                    .await?;
                return Ok(json!(session));
            }
            Method::Close => {
                self.close(
                    request.required("threadId")?,
                    request.host_id(),
                    request.input["deviceId"].as_str(),
                    request.input["shutdown"] == true,
                )
                .await?;
                return Ok(Value::Null);
            }
            Method::Shutdown => {
                self.shutdown(host, request.required("deviceId")?, request.platform()?)
                    .await?;
                return Ok(Value::Null);
            }
            Method::Action if request.input["type"] == "setKeyboardLanguage" => {
                let device = request.required("deviceId")?;
                return self
                    .set_keyboard_language(host, device, request.required("value")?)
                    .await;
            }
            Method::Detail | Method::Action => {
                let action = matches!(request.method, Method::Action).then_some(&request.input);
                return self
                    .detail(host, request.required("deviceId")?, action)
                    .await;
            }
        }
        Ok(self.state.wire())
    }

    async fn device_list(&self, input: &Value) -> HostResult<()> {
        if let Some(tool) = input["updateTool"].as_str() {
            let (_, host) = self.host(LOCAL_HOST_ID)?;
            let tool = if tool == "hub" {
                DeviceTool::Hub
            } else {
                DeviceTool::Agent
            };
            host.update_tool(tool).await?;
            self.inspect().await?;
            return Ok(());
        }
        if input["inspectOnly"] == true {
            self.inspect().await?;
        } else if let Some(id) = input["retryHostId"].as_str() {
            let (summary, host) = self.host(id)?;
            if enabled(&self.settings.current(), "enableDeviceSupport") {
                self.list_host(&summary, host.as_ref()).await;
            }
        } else {
            self.list().await?;
        }
        Ok(())
    }
}

fn action(input: &Value) -> Option<Value> {
    const STRING: Kind = Kind::Trimmed { max: None };
    const APP_ID: Field = required("appId", STRING);
    let kind = input["type"].as_str()?;
    let fields: &[Field] = match kind {
        "setAppearance" => &[required("value", Kind::Literal(&["light", "dark"]))],
        "setTextSize" => &[required(
            "value",
            Kind::Literal(&["small", "default", "large", "extra-large"]),
        )],
        "setKeyboard" => &[required("value", Kind::Literal(&["hardware", "software"]))],
        "setKeyboardLanguage" => &[required("value", Kind::Custom(language))],
        "setToggle" => &[
            required(
                "setting",
                Kind::Literal(&[
                    "reduceMotion",
                    "increaseContrast",
                    "reduceTransparency",
                    "showBorders",
                    "voiceOver",
                    "networkEnabled",
                ]),
            ),
            required("value", Kind::Boolean),
        ],
        "setLiquidGlass" => &[required("value", Kind::Literal(&["clear", "tinted"]))],
        "setColorFilter" => &[required(
            "value",
            Kind::Literal(&["none", "grayscale", "red-green", "green-red", "blue-yellow"]),
        )],
        "setOrientation" => &[required(
            "value",
            Kind::Literal(&[
                "portrait",
                "landscape_left",
                "portrait_upside_down",
                "landscape_right",
            ]),
        )],
        "setLocation" => &[
            required("latitude", Kind::Custom(coordinate::<90>)),
            required("longitude", Kind::Custom(coordinate::<180>)),
        ],
        "setPermission" => &[
            APP_ID,
            required(
                "permission",
                Kind::Literal(&[
                    "camera",
                    "microphone",
                    "photos",
                    "contacts",
                    "calendar",
                    "reminders",
                    "location",
                    "notifications",
                    "motion",
                    "media-library",
                    "faceid",
                ]),
            ),
            required("decision", Kind::Literal(&["grant", "revoke", "reset"])),
        ],
        "openUrl" => &[required("url", STRING)],
        "launchApp" | "terminateApp" => &[APP_ID],
        "sendPush" => &[APP_ID, required("payload", Kind::Custom(push_payload))],
        "clearLocation" | "shake" => &[],
        _ => return None,
    };
    let mut decoded = fields_from(TARGET, input)?;
    decoded.insert("type".into(), json!(kind));
    decoded.extend(fields_from(fields, input)?);
    Some(Value::Object(decoded))
}

fn fields_from(fields: &[Field], input: &Value) -> Option<Map<String, Value>> {
    encode_struct(fields, input.as_object()?, Stage::Decode)
}

fn coordinate<const LIMIT: i32>(value: &Value) -> Option<Value> {
    (value.as_f64()?.abs() <= f64::from(LIMIT)).then(|| value.clone())
}

fn language(value: &Value) -> Option<Value> {
    is_language(value.as_str()?).then(|| value.clone())
}

fn push_payload(value: &Value) -> Option<Value> {
    (value.is_string() || value.is_object()).then(|| value.clone())
}
