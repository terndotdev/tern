//! The preview browser tools: the browser tabs of the panel beside the calling
//! thread, seen and driven through the tern app that has them ([`bridge`]).
//! Their names and inputs are upstream's `preview` and `previewControls`
//! toolkits' (`apps/server/src/mcp/toolkits`).

mod act;
pub mod bridge;

use std::path::Path;
use std::time::Duration;

use base64::{Engine, engine::general_purpose::STANDARD};
use serde_json::{Value, json};
use tern_protocol::preview_automation::{
    Action, Address, ColorScheme, DEFAULT_TIMEOUT_MS, Operation, Picture, Readiness, Screenshot,
    Snapshot, Status, Viewport,
};

use super::{AgentTools, ToolResult, text};

/// The tabs [`tern_preview_list`] answers unless told otherwise.
const LISTED: u64 = 20;

pub(crate) fn is_tool(name: &str) -> bool {
    name.starts_with("preview_") || name.starts_with("tern_preview_")
}

/// What a tool's input asks for.
#[derive(Debug, PartialEq)]
struct Call {
    tab: Option<String>,
    operation: Operation,
    timeout: Duration,
}

impl AgentTools<'_> {
    /// The tool's whole MCP result, since a snapshot may carry a picture.
    pub(crate) async fn preview(&self, name: &str, input: &Value) -> Value {
        let outcome = match name {
            "preview_snapshot" => return self.preview_snapshot(input).await,
            "tern_preview_list" => self.preview_list(input).await,
            "preview_evaluate" => self.ask(name, input).await,
            _ => self.preview_status(name, input).await,
        };
        super::tool_result(outcome)
    }

    async fn ask(&self, name: &str, input: &Value) -> ToolResult {
        let Some(thread) = self.caller.thread_id() else {
            return Err("Only a tern thread's agent has a preview browser.".to_owned());
        };
        let Call {
            tab,
            mut operation,
            timeout,
        } = call(name, input)?;
        // Anyone's run may look at the thread's tabs; only one under way changes them.
        let shell = self.caller_shell(!operation.is_read()).await?;
        if let Operation::Act {
            action: Action::Upload { files, .. },
        } = &mut operation
        {
            *files = self.uploads(&shell, input).await?;
        }
        self.previews.request(thread, tab, operation, timeout).await
    }

    pub(crate) async fn preview_status(&self, name: &str, input: &Value) -> ToolResult {
        let answer = self.ask(name, input).await?;
        let status = serde_json::from_value::<Status>(answer).map_err(|_| malformed())?;
        serde_json::to_value(status).map_err(|error| error.to_string())
    }

    async fn preview_list(&self, input: &Value) -> ToolResult {
        let answer = self.ask("tern_preview_list", input).await?;
        let status = serde_json::from_value::<Status>(answer).map_err(|_| malformed())?;
        let start = usize::try_from(input["cursor"].as_u64().unwrap_or(0)).unwrap_or(usize::MAX);
        let limit = usize::try_from(input["limit"].as_u64().unwrap_or(LISTED)).unwrap_or(1);
        let end = start.saturating_add(limit);
        let total = status.tabs.len();
        let tabs: Vec<_> = status.tabs.into_iter().skip(start).take(limit).collect();
        Ok(json!({
            "sessions": tabs,
            "nextCursor": (end < total).then_some(end),
        }))
    }

    async fn preview_snapshot(&self, input: &Value) -> Value {
        match self.snapshot(input).await {
            Ok(result) => result,
            Err(message) => super::tool_result(Err(message)),
        }
    }

    async fn snapshot(&self, input: &Value) -> ToolResult {
        let answer = self.ask("preview_snapshot", input).await?;
        let mut page = serde_json::from_value::<Snapshot>(answer).map_err(|_| malformed())?;
        let include = input["includeImage"] == true;
        let save = input["save"] == true;
        let picture = page.screenshot.take();
        let url = page.url.clone();
        let mut meta = serde_json::to_value(page).map_err(|error| error.to_string())?;
        if !include && !save {
            return Ok(super::tool_result(Ok(meta)));
        }
        let (png, screenshot) = png(picture)?;
        meta["screenshot"] = screenshot;
        if save {
            let path = save_picture(self.browser_artifacts, &url, &png).await?;
            meta["screenshotPath"] = path.into();
        }
        Ok(if include {
            with_picture(meta, &png)
        } else {
            super::tool_result(Ok(meta))
        })
    }
}

/// The PNG an app sent, and what is said of it.
pub(crate) fn png(picture: Option<Screenshot>) -> Result<(Vec<u8>, Value), String> {
    let png = picture
        .and_then(|picture| STANDARD.decode(picture.data).ok())
        .filter(|png| png.len() >= 24 && png.starts_with(b"\x89PNG\r\n\x1a\n"))
        .ok_or("The page's picture did not come back as a PNG. Try again.")?;
    let side = |at: usize| u32::from_be_bytes([png[at], png[at + 1], png[at + 2], png[at + 3]]);
    let said = json!({ "mimeType": "image/png", "width": side(16), "height": side(20) });
    Ok((png, said))
}

/// A tool's result with a picture beside what it says.
pub(crate) fn with_picture(said: Value, png: &[u8]) -> Value {
    let mut result = super::tool_result(Ok(said));
    if let Some(content) = result["content"].as_array_mut() {
        content.push(
            json!({ "type": "image", "data": STANDARD.encode(png), "mimeType": "image/png" }),
        );
    }
    result
}

pub(crate) fn malformed() -> String {
    "The tern app's answer could not be read. Update tern if its app and server are different versions.".to_owned()
}

/// Writes a page's picture where upstream keeps its browser's files.
async fn save_picture(folder: &Path, url: &str, png: &[u8]) -> Result<String, String> {
    let name = format!(
        "browser-screenshot-{}-{}.png",
        site(url),
        uuid::Uuid::new_v4().simple()
    );
    let path = folder.join(name);
    let write = async {
        tokio::fs::create_dir_all(folder).await?;
        tokio::fs::write(&path, png).await
    };
    write.await.map_err(|error| {
        format!(
            "Could not save preview screenshot to {}: {error}",
            path.display()
        )
    })?;
    Ok(path.to_string_lossy().into_owned())
}

/// A page's host as a file name may have it, `screenshotSiteSlug`.
fn site(url: &str) -> String {
    let host = url::Url::parse(url)
        .ok()
        .and_then(|url| url.host_str().map(str::to_ascii_lowercase))
        .unwrap_or_default();
    let slug = host
        .split(|char: char| !char.is_ascii_alphanumeric())
        .filter(|part| !part.is_empty())
        .collect::<Vec<_>>()
        .join("-");
    match slug.get(..slug.len().min(40)) {
        Some(slug) if !slug.is_empty() => slug.to_owned(),
        _ => "page".to_owned(),
    }
}

/// What `name` asks for with `input`, whose shape the tool's schema checked.
fn call(name: &str, input: &Value) -> Result<Call, String> {
    let string = |field: &str| input[field].as_str().map(str::to_owned);
    let operation = match name {
        "preview_status" | "tern_preview_list" => Operation::Status,
        "preview_open" => {
            let reuse = input["reuseExistingTab"].as_bool().unwrap_or(true);
            if !reuse && input["tabId"].is_string() {
                return Err("tabId cannot be combined with reuseExistingTab=false.".to_owned());
            }
            // Models often pass a dev server as both; the target knows the machine.
            let address = match address(&input["target"])? {
                Some(target) => Some(target),
                None => string("url").map(|url| Address::Url { url }),
            };
            Operation::Open {
                address,
                show: input["open"]
                    .as_bool()
                    .or_else(|| input["show"].as_bool())
                    .unwrap_or(true),
                reuse,
            }
        }
        "preview_navigate" => {
            let address = match (string("url"), address(&input["target"])?) {
                (Some(url), None) => Address::Url { url },
                (None, Some(target)) => target,
                _ => return Err("Provide exactly one of url or target.".to_owned()),
            };
            Operation::Navigate {
                address,
                readiness: match text(input, "readiness") {
                    "domContentLoaded" => Readiness::DomContentLoaded,
                    "none" => Readiness::None,
                    _ => Readiness::Load,
                },
            }
        }
        "preview_snapshot" => Operation::Snapshot {
            picture: if input["save"] == true {
                Picture::Full
            } else if input["includeImage"] == true {
                Picture::Capped
            } else {
                Picture::None
            },
        },
        "preview_wait_for" => {
            let locator = match (string("locator"), string("selector")) {
                (Some(_), Some(_)) => {
                    return Err("Provide at most one of selector or locator.".to_owned());
                }
                (locator, selector) => {
                    locator.or_else(|| selector.map(|selector| format!("css={selector}")))
                }
            };
            let (text, url_includes) = (string("text"), string("urlIncludes"));
            if locator.is_none() && text.is_none() && url_includes.is_none() {
                return Err("Provide at least one wait condition.".to_owned());
            }
            Operation::WaitFor {
                locator,
                text,
                url_includes,
            }
        }
        "preview_resize" => Operation::Resize {
            viewport: viewport(input)?,
        },
        "preview_set_appearance" => Operation::SetColorScheme {
            color_scheme: match text(input, "colorScheme") {
                "dark" => ColorScheme::Dark,
                "light" => ColorScheme::Light,
                _ => ColorScheme::System,
            },
        },
        "tern_preview_close" => Operation::Close,
        "preview_act" => Operation::Act {
            action: act::action(input)?,
        },
        "preview_evaluate" => {
            let expression = text(input, "expression").trim();
            if expression.is_empty() {
                return Err("Pass an expression.".to_owned());
            }
            Operation::Evaluate {
                expression: expression.to_owned(),
                await_promise: input["awaitPromise"].as_bool().unwrap_or(true),
            }
        }
        "preview_dialog" => Operation::Dialog {
            accept: input["accept"] == true,
            text: string("promptText"),
        },
        _ => return Err(format!("Tool '{name}' is unavailable")),
    };
    if let Operation::Open {
        address: Some(address),
        ..
    }
    | Operation::Navigate { address, .. } = &operation
        && let Some(why) = address.check()
    {
        return Err(why);
    }
    Ok(Call {
        tab: string("tabId"),
        operation,
        timeout: Duration::from_millis(input["timeoutMs"].as_u64().unwrap_or(DEFAULT_TIMEOUT_MS)),
    })
}

/// A `BrowserNavigationTarget`, or tern's own file target, none when the tool
/// got none.
fn address(target: &Value) -> Result<Option<Address>, String> {
    if target.is_null() {
        return Ok(None);
    }
    let own = |field: &str| target[field].as_str().map(str::to_owned);
    match text(target, "kind") {
        "url" => own("url")
            .map(|url| Some(Address::Url { url }))
            .ok_or_else(|| "Pass target.url.".to_owned()),
        "environment-port" => {
            let port = target["port"]
                .as_u64()
                .and_then(|port| u16::try_from(port).ok())
                .ok_or("Pass target.port, from 1 to 65535.")?;
            Ok(Some(Address::EnvironmentPort {
                port,
                https: target["protocol"] == "https",
                path: own("path"),
            }))
        }
        // The app opens it as the address bar opens a `file://` URL, only
        // inside the thread's folder. A path on this machine names it.
        "file" => {
            let path = own("path").ok_or("Pass target.path.")?;
            url::Url::from_file_path(&path)
                .map(|url| Some(Address::Url { url: url.into() }))
                .map_err(|()| {
                    format!(
                        "{path:?} is not an absolute path. Pass the HTML file's absolute path, inside this thread's folder."
                    )
                })
        }
        _ => Err("Pass target.kind as url, environment-port or file.".to_owned()),
    }
}

/// The size `preview_resize` asks for, with upstream's rules for what goes with
/// each mode.
fn viewport(input: &Value) -> Result<Viewport, String> {
    let preset = input["preset"].as_str();
    let orientation = input["orientation"].as_str();
    let side = |field: &str| {
        input[field]
            .as_u64()
            .and_then(|side| u32::try_from(side).ok())
    };
    let size = match (side("width"), side("height")) {
        (Some(width), Some(height)) => Some((width, height)),
        (None, None) => None,
        _ => return Err("Custom dimensions require both width and height.".to_owned()),
    };
    let viewport = match (text(input, "mode"), preset, size) {
        ("fill", None, None) if orientation.is_none() => Viewport::Fill,
        ("fill", ..) => {
            return Err(
                "Fill mode does not accept a preset, dimensions, or orientation.".to_owned(),
            );
        }
        ("freeform", None, Some((width, height))) if orientation.is_none() => {
            Viewport::Freeform { width, height }
        }
        ("freeform", ..) => {
            return Err(
                "Freeform mode requires width and height and does not accept a preset or orientation."
                    .to_owned(),
            );
        }
        (_, Some(preset), None) => {
            Viewport::preset(preset, orientation.map(|way| way == "landscape"))
                .ok_or_else(|| format!("There is no preset named {preset:?}."))?
        }
        _ => {
            return Err(
                "Preset mode requires a preset and does not accept custom dimensions.".to_owned(),
            );
        }
    };
    match viewport.check() {
        Some(why) => Err(why),
        None => Ok(viewport),
    }
}

#[cfg(test)]
mod tests;
