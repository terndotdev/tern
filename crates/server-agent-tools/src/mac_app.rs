//! The Mac app tools, tern's own: the window the user shares in the Mac app
//! tab, seen and driven through the app on this Mac (`tern_server_devices::mac_app`).
use base64::{Engine, engine::general_purpose::STANDARD};
use serde_json::{Value, json};
use tern_protocol::mac_app::MacAppAction;
use tern_server_devices::mac_app;

use super::{AgentTools, Caller, ToolResult, text};

impl AgentTools<'_> {
    /// Whether the caller gets the Mac app tools: a thread whose session opened
    /// while the setting let agents use the tab.
    pub(crate) fn mac_app_available(&self) -> bool {
        matches!(&self.caller, Caller::Thread(caller) if caller.mac_app)
    }

    pub(crate) async fn mac_app(&self, name: &str, input: &Value) -> ToolResult {
        // The setting is read again for each call, so turning it off stops a session that
        // opened while it was on.
        if !mac_app::enabled(self.settings) {
            return Err(mac_app::OFF.to_owned());
        }
        if name == "mac_app_status" {
            let status = self.mac_app.status(self.settings);
            return serde_json::to_value(status).map_err(|error| error.to_string());
        }
        let action = action(name, input)?;
        if action.is_input() {
            // Only a run that is under way drives the window, as only one opens a device.
            self.caller_shell(true).await?;
        }
        let window = self.mac_app.status(self.settings).window;
        let mut result = self.mac_app.control(self.settings, action).await?;
        if let (Some(window), Some(result)) = (window, result.as_object_mut()) {
            result
                .entry("window")
                .or_insert_with(|| json!({"app": window.app, "title": window.title, "width": window.width, "height": window.height}));
        }
        Ok(result)
    }
}

/// The action a tool's input asks for. The tool schema already checked the
/// input's shape; the bridge checks it against the window.
fn action(name: &str, input: &Value) -> Result<MacAppAction, String> {
    let kind = match name {
        "mac_app_screenshot" => "screenshot",
        "mac_app_click" => "click",
        "mac_app_drag" => "drag",
        "mac_app_scroll" => "scroll",
        "mac_app_type_text" => "typeText",
        "mac_app_press_key" => "pressKey",
        _ => return Err(format!("Tool '{name}' is unavailable")),
    };
    let mut request = input.as_object().cloned().unwrap_or_default();
    request.insert("action".to_owned(), kind.into());
    serde_json::from_value(Value::Object(request))
        .map_err(|error| format!("Invalid parameters for tool '{name}': {error}"))
}

/// The picture the app took, as an MCP image with its size beside it.
pub(crate) fn image(shot: Value) -> Value {
    let png = STANDARD
        .decode(text(&shot, "png"))
        .ok()
        .filter(|bytes| bytes.len() >= 24 && bytes.starts_with(b"\x89PNG\r\n\x1a\n"));
    let Some(png) = png else {
        return super::tool_result(Err(
            "The Mac app screenshot did not come back as a PNG. Try again.".to_owned(),
        ));
    };
    let dimension =
        |start: usize| u32::from_be_bytes(png[start..start + 4].try_into().expect("PNG dimension"));
    let (width, height) = (dimension(16), dimension(20));
    let points = shot["window"]["width"].as_f64().filter(|width| *width > 0.);
    let meta = json!({
        "window": shot["window"],
        "screenshot": {
            "mimeType": "image/png",
            "width": width,
            "height": height,
            "scale": points.map(|points| f64::from(width) / points),
        },
    });
    let image = json!({"type": "image", "data": STANDARD.encode(&png), "mimeType": "image/png"});
    json!({
        "content": [{"type": "text", "text": meta.to_string()}, image],
        "structuredContent": meta,
        "isError": false,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use tern_protocol::mac_app::{KeyModifier, MouseButton};

    #[test]
    fn each_tool_asks_for_its_action() {
        assert_eq!(
            action("mac_app_click", &json!({"x": 1, "y": 2, "button": "right"})),
            Ok(MacAppAction::Click {
                x: 1.,
                y: 2.,
                button: MouseButton::Right,
                clicks: 1,
                modifiers: Vec::new(),
            })
        );
        assert_eq!(
            action(
                "mac_app_press_key",
                &json!({"key": "s", "modifiers": ["command"]})
            ),
            Ok(MacAppAction::PressKey {
                key: "s".into(),
                modifiers: vec![KeyModifier::Command],
            })
        );
        assert_eq!(
            action("mac_app_screenshot", &json!({})),
            Ok(MacAppAction::Screenshot)
        );
        assert!(action("mac_app_unknown", &json!({})).is_err());
    }

    #[test]
    fn a_screenshot_that_is_no_png_is_an_error() {
        let result = image(json!({"png": STANDARD.encode(b"not a picture at all, really")}));
        assert_eq!(result["isError"], true);
    }

    #[test]
    fn a_screenshot_says_its_scale_against_the_window() {
        let mut png = b"\x89PNG\r\n\x1a\n\0\0\0\rIHDR".to_vec();
        png.extend(1600u32.to_be_bytes());
        png.extend(1200u32.to_be_bytes());
        let result = image(json!({
            "png": STANDARD.encode(&png),
            "window": {"width": 800.0, "height": 600.0},
        }));
        assert_eq!(result["isError"], false);
        assert_eq!(result["structuredContent"]["screenshot"]["scale"], 2.0);
        assert_eq!(result["content"][1]["type"], "image");
    }
}
