//! What the tools read from the device hub itself, not the server: the app
//! in front of a simulator, its event log, and the frames of a device's
//! accessibility elements.
//!
//! Ported from `upstream/apps/web/src/components/device/deviceHubApi.ts`.

use std::time::Duration;

use serde_json::Value;
use tern_protocol::device::DevicePlatform;

use crate::device::encode;

/// How often the accessibility elements are read while their frames show.
pub const AX_POLL_SECONDS: u64 = 2;
/// The most accessibility elements drawn.
const AX_ELEMENT_LIMIT: usize = 500;
/// The most event log entries kept.
pub const EVENT_LOG_LIMIT: usize = 100;
/// How long a simulator takes to put its app away once Home is pressed,
/// before the hub's stream of the app in front is read anew.
pub const FOREGROUND_SETTLE: Duration = Duration::from_secs(1);
/// The Home screen. The hub names it when it reads the app in front from
/// the screen, as on a fresh stream with no app open.
const SPRINGBOARD: &str = "com.apple.springboard";

/// An address on the device's hub, through the server.
pub fn vendor_url(origin: &str, base_path: &str, platform: DevicePlatform, path: &str) -> String {
    let http = origin
        .replacen("ws://", "http://", 1)
        .replacen("wss://", "https://", 1);
    let vendor = match platform {
        DevicePlatform::Ios => "serve-sim",
        DevicePlatform::Android => "serve-emu",
    };
    format!(
        "{}{}/vendor/{vendor}{path}",
        http.trim_end_matches('/'),
        base_path.trim_end_matches('/'),
    )
}

/// The hub's stream of the app in front of a simulator.
pub fn foreground_path(device: &str) -> String {
    format!("/appstate?device={}", encode(device))
}

/// The hub's stream of a simulator's event log.
pub fn event_log_path(device: &str) -> String {
    format!(
        "/api/event-log/events?device={}&limit={EVENT_LOG_LIMIT}",
        encode(device)
    )
}

/// Where the hub reads a device's accessibility tree.
pub fn ax_path(device: &str, host: &str, platform: DevicePlatform) -> String {
    match platform {
        DevicePlatform::Ios => format!("/helper/{}/ax", encode(device)),
        DevicePlatform::Android => format!(
            "/api/accessibility?device={}&hostId={}",
            encode(device),
            encode(host)
        ),
    }
}

/// Reads server-sent events as they arrive, a line at a time, and gives
/// each message's data, as a browser's `EventSource` does.
#[derive(Debug, Default)]
pub struct EventStream {
    data: Option<String>,
    event: Option<String>,
}

impl EventStream {
    /// Takes one line, without its line end, and gives the data of the
    /// message it ends, if any.
    pub fn line(&mut self, line: &str) -> Option<String> {
        if line.is_empty() {
            let data = self.data.take();
            // Only unnamed messages and those named "message" reach an
            // `EventSource`'s message listener.
            let named = self
                .event
                .take()
                .is_some_and(|event| !event.is_empty() && event != "message");
            return data.filter(|_| !named).map(|mut data| {
                data.pop();
                data
            });
        }
        if line.starts_with(':') {
            return None;
        }
        let (field, value) = line.split_once(':').unwrap_or((line, ""));
        let value = value.strip_prefix(' ').unwrap_or(value);
        match field {
            "data" => {
                let data = self.data.get_or_insert_with(String::new);
                data.push_str(value);
                data.push('\n');
            }
            "event" => self.event = Some(value.to_owned()),
            _ => {}
        }
        None
    }
}

/// What the hub says of the app in front: `Some(None)` when none is, the
/// Home screen included, `None` for a message that says neither.
///
/// The hub only says when an app comes to the front, never when it leaves:
/// going Home or terminating the app sends nothing. See
/// [`crate::tools::foreground_after_home`] and
/// [`crate::tools::foreground_after_terminate`].
pub fn foreground_message(data: &str) -> Option<Option<String>> {
    let value: Value = serde_json::from_str(data).ok()?;
    let object = value.as_object()?;
    match object.get("bundleId")? {
        Value::Null => Some(None),
        Value::String(id) if id.is_empty() || id == SPRINGBOARD => Some(None),
        Value::String(id) => Some(Some(id.clone())),
        _ => None,
    }
}

/// One entry of a simulator's event log.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct EventLogEntry {
    pub id: i64,
    pub timestamp: String,
    pub summary: String,
}

impl EventLogEntry {
    fn from_value(raw: &Value) -> Option<Self> {
        let object = raw.as_object()?;
        let id = object.get("id")?.as_f64()? as i64;
        let text = |key: &str| object.get(key).and_then(Value::as_str);
        Some(Self {
            id,
            timestamp: text("timestamp").unwrap_or_default().to_owned(),
            summary: text("summary")
                .or_else(|| text("msg"))
                .unwrap_or_default()
                .to_owned(),
        })
    }

    /// The time of day it happened, `HH:MM:SS`, cut from its ISO timestamp.
    pub fn clock(&self) -> &str {
        let end = self.timestamp.len().min(19);
        self.timestamp.get(11.min(end)..end).unwrap_or_default()
    }
}

/// A message of the event log stream: entries, and whether they replace
/// the log rather than add to it.
pub fn event_log_message(data: &str) -> Option<(Vec<EventLogEntry>, bool)> {
    let value: Value = serde_json::from_str(data).ok()?;
    let object = value.as_object()?;
    if let Some(Value::Array(events)) = object.get("events") {
        let entries = events
            .iter()
            .filter_map(EventLogEntry::from_value)
            .collect();
        return Some((entries, true));
    }
    let entry = EventLogEntry::from_value(object.get("event")?)?;
    Some((vec![entry], false))
}

/// The log with `incoming` added, or in its place when `reset`, keeping
/// the newest entries up to the limit.
pub fn append_event_log(
    current: &mut Vec<EventLogEntry>,
    incoming: Vec<EventLogEntry>,
    reset: bool,
) {
    if reset {
        current.clear();
    }
    current.extend(incoming);
    let over = current.len().saturating_sub(EVENT_LOG_LIMIT);
    current.drain(..over);
}

/// An accessibility element's frame, as a part of the screen: 0 to 1 on
/// both axes.
#[derive(Debug, Clone, PartialEq)]
pub struct AxElement {
    pub id: String,
    pub label: String,
    pub x: f32,
    pub y: f32,
    pub width: f32,
    pub height: f32,
}

fn number(value: Option<&Value>, fallback: f64) -> f64 {
    value
        .and_then(Value::as_f64)
        .filter(|value| value.is_finite())
        .unwrap_or(fallback)
}

/// The elements in the hub's answer for a device's accessibility tree.
/// A missing tree is a failed read. A valid empty tree clears the frames.
pub fn ax_elements(platform: DevicePlatform, payload: &Value) -> Option<Vec<AxElement>> {
    match platform {
        DevicePlatform::Ios => payload.as_array().map(|roots| ios_ax(roots)),
        DevicePlatform::Android if payload.get("ok") == Some(&Value::Bool(false)) => None,
        DevicePlatform::Android => payload
            .get("nodes")
            .and_then(Value::as_array)
            .map(|nodes| android_ax(nodes)),
    }
}

fn ios_ax(roots: &[Value]) -> Vec<AxElement> {
    let root_frame = roots.first().and_then(|root| root.get("frame"));
    let screen_width = number(root_frame.and_then(|f| f.get("width")), 1.).max(1.);
    let screen_height = number(root_frame.and_then(|f| f.get("height")), 1.).max(1.);
    let mut elements = Vec::new();
    fn visit(node: &Value, path: String, screen: (f64, f64), elements: &mut Vec<AxElement>) {
        if elements.len() >= AX_ELEMENT_LIMIT || !node.is_object() {
            return;
        }
        let Some(frame) = node.get("frame").filter(|frame| frame.is_object()) else {
            return;
        };
        let width = number(frame.get("width"), 0.);
        let height = number(frame.get("height"), 0.);
        let covers_screen = (width - screen.0).abs() < 0.5 && (height - screen.1).abs() < 0.5;
        if !covers_screen && width > 0. && height > 0. {
            let text = |key: &str| node.get(key).and_then(Value::as_str);
            elements.push(AxElement {
                id: text("AXUniqueId").map_or_else(|| path.clone(), str::to_owned),
                label: text("AXLabel").unwrap_or_default().to_owned(),
                x: (number(frame.get("x"), 0.) / screen.0) as f32,
                y: (number(frame.get("y"), 0.) / screen.1) as f32,
                width: (width / screen.0) as f32,
                height: (height / screen.1) as f32,
            });
        }
        if let Some(children) = node.get("children").and_then(Value::as_array) {
            for (index, child) in children.iter().enumerate() {
                visit(child, format!("{path}.{index}"), screen, elements);
            }
        }
    }
    for (index, root) in roots.iter().enumerate() {
        visit(
            root,
            index.to_string(),
            (screen_width, screen_height),
            &mut elements,
        );
    }
    elements
}

fn android_ax(nodes: &[Value]) -> Vec<AxElement> {
    let nodes: Vec<&Value> = nodes
        .iter()
        .filter(|node| node.get("bounds").is_some_and(Value::is_object))
        .collect();
    let root = nodes.first().and_then(|node| node.get("bounds"));
    let screen_width = number(root.and_then(|b| b.get("right")), 1.).max(1.);
    let screen_height = number(root.and_then(|b| b.get("bottom")), 1.).max(1.);
    nodes
        .iter()
        .skip(1)
        .filter_map(|node| {
            let bounds = node.get("bounds")?;
            let left = number(bounds.get("left"), 0.);
            let top = number(bounds.get("top"), 0.);
            let width = (number(bounds.get("right"), left) - left) / screen_width;
            let height = (number(bounds.get("bottom"), top) - top) / screen_height;
            let text = |key: &str| node.get(key).and_then(Value::as_str).unwrap_or_default();
            let label = if text("text").is_empty() {
                text("contentDescription")
            } else {
                text("text")
            };
            if width >= 0.95 && height >= 0.9 {
                return None;
            }
            if label.is_empty() && node.get("clickable") != Some(&Value::Bool(true)) {
                return None;
            }
            let id = match node.get("id") {
                None | Some(Value::Null) => String::new(),
                Some(Value::String(id)) => id.clone(),
                Some(other) => other.to_string(),
            };
            Some(AxElement {
                id,
                label: label.to_owned(),
                x: (left / screen_width) as f32,
                y: (top / screen_height) as f32,
                width: width as f32,
                height: height as f32,
            })
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn hub_addresses_name_the_platforms_vendor() {
        assert_eq!(
            vendor_url(
                "ws://127.0.0.1:4317/",
                "/api/device-hub",
                DevicePlatform::Ios,
                &foreground_path("ABC 1"),
            ),
            "http://127.0.0.1:4317/api/device-hub/vendor/serve-sim/appstate?device=ABC%201"
        );
        assert_eq!(
            vendor_url(
                "wss://host",
                "/api/device-hub",
                DevicePlatform::Android,
                &ax_path("emulator-5554", "a & b", DevicePlatform::Android),
            ),
            "https://host/api/device-hub/vendor/serve-emu/api/accessibility?device=emulator-5554&hostId=a%20%26%20b"
        );
        assert_eq!(ax_path("U", "local", DevicePlatform::Ios), "/helper/U/ax");
        assert_eq!(
            event_log_path("U"),
            "/api/event-log/events?device=U&limit=100"
        );
    }

    #[test]
    fn server_sent_events_give_each_messages_data() {
        let mut stream = EventStream::default();
        assert_eq!(stream.line(": keep alive"), None);
        assert_eq!(stream.line(""), None);
        assert_eq!(stream.line("data: {\"a\":1}"), None);
        assert_eq!(stream.line("data:2"), None);
        assert_eq!(stream.line(""), Some("{\"a\":1}\n2".into()));
        assert_eq!(stream.line("event: ping"), None);
        assert_eq!(stream.line("data: x"), None);
        assert_eq!(stream.line(""), None);
        assert_eq!(stream.line("event: message"), None);
        assert_eq!(stream.line("data: y"), None);
        assert_eq!(stream.line(""), Some("y".into()));
        assert_eq!(stream.line("data"), None);
        assert_eq!(stream.line(""), Some(String::new()));
    }

    #[test]
    fn the_hub_names_the_app_in_front() {
        assert_eq!(
            foreground_message(r#"{"bundleId":"com.apple.Preferences","pid":3}"#),
            Some(Some("com.apple.Preferences".into()))
        );
        assert_eq!(foreground_message(r#"{"bundleId":null}"#), Some(None));
        assert_eq!(foreground_message(r#"{"bundleId":""}"#), Some(None));
        // A fresh stream reads the screen, and names the Home screen when
        // no app is open; it has nothing to terminate.
        assert_eq!(
            foreground_message(
                r#"{"bundleId":"com.apple.springboard","pid":30341,"isReactNative":false,"label":"SpringBoard"}"#
            ),
            Some(None)
        );
        assert_eq!(foreground_message(r#"{"pid":3}"#), None);
        assert_eq!(foreground_message(r#"{"bundleId":3}"#), None);
    }

    #[test]
    fn the_event_log_starts_over_on_a_batch_and_keeps_the_newest() {
        let (first, reset) = event_log_message(
            r#"{"events":[{"id":1,"timestamp":"2026-12-02T10:11:12.345Z","summary":"Launched"},{"id":"x"}]}"#,
        )
        .expect("a batch");
        assert!(reset);
        assert_eq!(first.len(), 1);
        assert_eq!(first[0].clock(), "10:11:12");
        let (next, reset) =
            event_log_message(r#"{"event":{"id":2,"msg":"Tapped"}}"#).expect("an event");
        assert!(!reset);
        assert_eq!(next[0].summary, "Tapped");
        assert_eq!(next[0].clock(), "");

        let mut log = Vec::new();
        append_event_log(&mut log, first, true);
        append_event_log(&mut log, next, false);
        assert_eq!(log.iter().map(|e| e.id).collect::<Vec<_>>(), [1, 2]);
        let many = (0..150)
            .map(|id| EventLogEntry {
                id,
                timestamp: String::new(),
                summary: String::new(),
            })
            .collect();
        append_event_log(&mut log, many, false);
        assert_eq!(log.len(), EVENT_LOG_LIMIT);
        assert_eq!(log.first().map(|e| e.id), Some(50));
        append_event_log(&mut log, Vec::new(), true);
        assert!(log.is_empty());
    }

    #[test]
    fn a_simulators_elements_leave_out_the_screen_itself() {
        let tree = json!([{
            "frame": {"x": 0, "y": 0, "width": 400, "height": 800},
            "type": "Application",
            "children": [
                {"frame": {"x": 40, "y": 80, "width": 200, "height": 40}, "AXLabel": "Settings", "AXUniqueId": "settings"},
                {"frame": {"x": 0, "y": 0, "width": 0, "height": 10}},
                {"frame": {"x": 0, "y": 400, "width": 400, "height": 400},
                 "children": [{"frame": {"x": 1, "y": 2, "width": 3, "height": 4}}]}
            ]
        }]);
        let elements = ax_elements(DevicePlatform::Ios, &tree).unwrap();
        assert_eq!(elements.len(), 3);
        assert_eq!(elements[0].id, "settings");
        assert_eq!(elements[0].label, "Settings");
        assert_eq!(
            (
                elements[0].x,
                elements[0].y,
                elements[0].width,
                elements[0].height
            ),
            (0.1, 0.1, 0.5, 0.05)
        );
        assert_eq!(elements[1].id, "0.2");
        assert_eq!(elements[2].id, "0.2.0");
        assert!(ax_elements(DevicePlatform::Ios, &json!({"error": "no helper"})).is_none());
    }

    #[test]
    fn an_emulators_elements_need_a_label_or_a_tap() {
        let tree = json!({"nodes": [
            {"bounds": {"left": 0, "top": 0, "right": 1000, "bottom": 2000}},
            {"id": 7, "text": "OK", "bounds": {"left": 100, "top": 200, "right": 300, "bottom": 400}},
            {"id": "b", "contentDescription": "Back", "bounds": {"left": 0, "top": 0, "right": 100, "bottom": 100}},
            {"id": "c", "clickable": true, "bounds": {"left": 0, "top": 0, "right": 50, "bottom": 50}},
            {"id": "d", "bounds": {"left": 0, "top": 0, "right": 50, "bottom": 50}},
            {"id": "e", "text": "Full", "bounds": {"left": 0, "top": 0, "right": 1000, "bottom": 1900}},
            {"id": "f", "text": "No bounds"}
        ]});
        let elements = ax_elements(DevicePlatform::Android, &tree).unwrap();
        let ids: Vec<_> = elements.iter().map(|e| e.id.as_str()).collect();
        assert_eq!(ids, ["7", "b", "c"]);
        assert_eq!(elements[0].label, "OK");
        assert_eq!(
            (
                elements[0].x,
                elements[0].y,
                elements[0].width,
                elements[0].height
            ),
            (0.1, 0.1, 0.2, 0.1)
        );
        assert_eq!(elements[1].label, "Back");
    }
}
