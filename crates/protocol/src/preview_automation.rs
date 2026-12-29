//! Agent access to the browser tabs of the panel beside the conversation, and
//! to opening its other tabs ([`Operation::OpenPanel`]).
//!
//! The tabs are native web views of the tern app, so the app does the work:
//! it follows [`SUBSCRIBE_REQUESTS`] on each server it is connected to, tells
//! it which tabs it has with [`REPORT`], and answers each request with
//! [`RESPOND`]. Agents reach the tabs through the server's MCP tools, whose
//! inputs are upstream's (`packages/contracts/src/previewAutomation.ts`). What
//! goes between the server and the app is tern's own, since upstream drives an
//! Electron view.

use serde::{Deserialize, Serialize};

use crate::ids::ThreadId;
use crate::preview::PREVIEW_URL_MAX_LENGTH;

/// A stream of [`RequestItem`]s for an app that has browser tabs.
pub const SUBSCRIBE_REQUESTS: &str = "previewAutomation.subscribeRequests";
/// Takes a [`ReportInput`]: the tabs the app has now.
pub const REPORT: &str = "previewAutomation.report";
/// Takes a [`RespondInput`]: how a request of the stream went.
pub const RESPOND: &str = "previewAutomation.respond";

/// How long a request may take unless it says.
pub const DEFAULT_TIMEOUT_MS: u64 = 15_000;
/// The longest a request may ask for.
pub const MAX_TIMEOUT_MS: u64 = 60_000;
/// The smallest and largest side of a viewport, and the most pixels it has.
pub const MIN_VIEWPORT: u32 = 240;
pub const MAX_VIEWPORT: u32 = 3_840;
pub const MAX_VIEWPORT_AREA: u32 = 3_840 * 2_160;

/// What the app shows, so a request goes to the window that has the thread.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ReportInput {
    /// The app's window is the one the user works in.
    pub active: bool,
    /// The thread on screen.
    pub thread_id: Option<ThreadId>,
    pub tabs: Vec<ReportedTab>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ReportedTab {
    pub thread_id: ThreadId,
    pub tab_id: String,
}

/// What the stream of [`SUBSCRIBE_REQUESTS`] sends.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "camelCase")]
pub enum RequestItem {
    /// The stream is open: the server knows none of the app's tabs, so the app
    /// reports them.
    Ready,
    Request(Request),
}

/// Something an agent asks of `thread_id`'s tabs.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Request {
    pub request_id: String,
    pub thread_id: ThreadId,
    /// The tab it names, or none for the one the agent works in.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub tab_id: Option<String>,
    pub operation: Operation,
    /// The app gives up and says so once this passes.
    pub timeout_ms: u64,
}

/// How a request went: what it did, or why it did not.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct RespondInput {
    pub request_id: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub result: Option<serde_json::Value>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub error: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "camelCase")]
pub enum Operation {
    /// Answers a [`Status`].
    Status,
    /// Opens a tab, or brings back the one the agent works in, and loads
    /// `address` in it. Answers a [`Status`].
    Open {
        address: Option<Address>,
        /// The panel shows the tab.
        show: bool,
        /// Use the agent's tab when there is one.
        reuse: bool,
    },
    /// Answers a [`Status`].
    Navigate {
        address: Address,
        readiness: Readiness,
    },
    /// Answers a [`Snapshot`].
    Snapshot { picture: Picture },
    /// Waits until every condition holds. Answers a [`Status`].
    #[serde(rename_all = "camelCase")]
    WaitFor {
        locator: Option<String>,
        text: Option<String>,
        url_includes: Option<String>,
    },
    /// Answers a [`Status`].
    Resize { viewport: Viewport },
    /// Answers a [`Status`].
    #[serde(rename_all = "camelCase")]
    SetColorScheme { color_scheme: ColorScheme },
    /// Closes the tab the request names. Answers a [`Status`] of those left.
    Close,
    /// Waits until what it names can take it, then does it as the user would.
    /// Answers a [`Status`], with what is selected after a [`Action::Select`].
    Act { action: Action },
    /// Runs a script in the page, among the page's own. Answers its value as
    /// `{ value }`.
    #[serde(rename_all = "camelCase")]
    Evaluate {
        expression: String,
        await_promise: bool,
    },
    /// Answers the dialog the page waits on. Answers a [`Status`].
    Dialog {
        accept: bool,
        /// What a prompt gets.
        text: Option<String>,
    },
    /// Draws a page of the agent's own out of sight, in none of the tabs.
    /// Answers a [`Rendered`].
    #[serde(rename_all = "camelCase")]
    Render {
        /// Nothing in it points at a file: the server put its images in it.
        html: String,
        /// In CSS pixels.
        width: u32,
        color_scheme: ColorScheme,
    },
    /// Shows a tab of the thread's panel that is no browser tab, which needs
    /// no web view. Answers a [`PanelOpened`].
    OpenPanel { panel: PanelTarget },
}

/// A tab of the panel beside a thread, other than a browser tab.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "tab", rename_all = "kebab-case")]
pub enum PanelTarget {
    Explorer,
    Search,
    SourceControl,
    Changes,
    PullRequest,
    Device,
    Docker,
    /// The work board's tab, which tern no longer has. Kept so an older
    /// peer's request still reads; the app answers that it is gone.
    WorkBoard,
    MacApp,
    File {
        /// From the thread's folder, with no `..` in it.
        path: String,
        line: Option<u32>,
    },
    #[serde(rename_all = "camelCase")]
    Terminal {
        /// The terminal to show, or none for one the panel has, else a new one.
        terminal_id: Option<String>,
        /// Start another one.
        fresh: bool,
    },
    SideChat,
}

/// What [`Operation::OpenPanel`] came to.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PanelOpened {
    /// The user sees it now. Otherwise it shows once they go to the thread.
    pub visible: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub terminal_id: Option<String>,
    /// The side chat's own thread.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub side_chat_thread_id: Option<ThreadId>,
    /// Why no tab opened, for the agent, when what it asked for shows
    /// elsewhere already.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub note: Option<String>,
}

/// Something done in a page.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "action", rename_all = "camelCase")]
pub enum Action {
    Click {
        target: Target,
        button: Button,
        /// 1 to 3.
        count: u32,
    },
    /// Types into `locator`, or what has the page's focus.
    Type {
        locator: Option<String>,
        text: String,
        /// In place of what is there.
        clear: bool,
    },
    Hover {
        target: Target,
    },
    /// Selects `values` in a `<select>`, by value or label, and nothing else.
    Select {
        locator: String,
        values: Vec<String>,
    },
    Drag {
        source: String,
        target: String,
    },
    /// Gives an `<input type=file>` files the server read.
    Upload {
        locator: String,
        files: Vec<File>,
    },
    Press {
        key: String,
        modifiers: Vec<Modifier>,
    },
    /// Scrolls the page, or what `locator` is in.
    #[serde(rename_all = "camelCase")]
    Scroll {
        locator: Option<String>,
        delta_x: f64,
        delta_y: f64,
    },
}

/// Where in the page.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(untagged)]
pub enum Target {
    Locator {
        locator: String,
    },
    /// CSS pixels from the top left of what shows.
    Point {
        x: f64,
        y: f64,
    },
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum Button {
    #[default]
    Left,
    Right,
    Middle,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum Modifier {
    Alt,
    Control,
    Meta,
    Shift,
}

/// A file for the page.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct File {
    pub name: String,
    /// Its MIME type, empty when its name does not tell.
    pub mime: String,
    /// In base64.
    pub data: String,
}

impl Operation {
    /// Whether it only looks, which a thread may do with no run under way.
    pub fn is_read(&self) -> bool {
        matches!(
            self,
            Self::Status | Self::Snapshot { .. } | Self::WaitFor { .. } | Self::Render { .. }
        )
    }
}

/// What a tab loads. A file inside the thread's folder comes as its absolute
/// path or `file://` URL, which the app reads itself while the thread's server
/// runs on its machine, and else loads from where that server serves it
/// (`CreateAssetUrlInput::workspace_file`). The app refuses other schemes.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "camelCase")]
pub enum Address {
    /// An `http` or `https` URL, a bare host, or a file's absolute path or
    /// `file://` URL.
    Url { url: String },
    /// A dev server on the machine the thread runs on.
    EnvironmentPort {
        port: u16,
        https: bool,
        path: Option<String>,
    },
}

impl Address {
    /// Why it names nothing a tab can load, in words an agent can act on.
    pub fn check(&self) -> Option<String> {
        match self {
            Self::Url { url } => {
                let length = url.chars().count();
                if url.trim() != url || length == 0 || length > PREVIEW_URL_MAX_LENGTH {
                    Some(format!(
                        "Pass a URL of 1 to {PREVIEW_URL_MAX_LENGTH} characters with no spaces around it."
                    ))
                } else {
                    None
                }
            }
            Self::EnvironmentPort { port, path, .. } => {
                let path = path.as_deref().unwrap_or_default();
                if *port == 0 {
                    Some("Pass a port from 1 to 65535.".to_owned())
                } else if path.chars().count() > PREVIEW_URL_MAX_LENGTH {
                    Some(format!(
                        "Pass a path of at most {PREVIEW_URL_MAX_LENGTH} characters."
                    ))
                } else if !path.is_empty() && !path.starts_with(['/', '?', '#']) {
                    // `@host/` after the port would make the port a password.
                    Some("Start the path with /, ? or #.".to_owned())
                } else {
                    None
                }
            }
        }
    }
}

/// How far a load goes before its request is answered.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum Readiness {
    #[default]
    Load,
    DomContentLoaded,
    None,
}

/// The picture a snapshot takes of the page.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum Picture {
    None,
    /// Small enough for a model to read.
    Capped,
    /// Every pixel the screen has, for a person.
    Full,
}

/// The size a tab lays its page out in.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "_tag", rename_all = "camelCase")]
pub enum Viewport {
    /// All of the tab.
    #[default]
    Fill,
    Freeform {
        width: u32,
        height: u32,
    },
    #[serde(rename_all = "camelCase")]
    Preset {
        width: u32,
        height: u32,
        preset_id: String,
    },
}

/// The devices a viewport may be named after, in upstream's order, with their
/// size in CSS pixels (`packages/shared/src/previewViewport.ts`).
pub const VIEWPORT_PRESETS: [(&str, u32, u32); 17] = [
    ("iphone-se", 375, 667),
    ("iphone-xr", 414, 896),
    ("iphone-12-pro", 390, 844),
    ("iphone-14-pro-max", 430, 932),
    ("pixel-7", 412, 915),
    ("samsung-galaxy-s8-plus", 360, 740),
    ("samsung-galaxy-s20-ultra", 412, 915),
    ("ipad-mini", 768, 1024),
    ("ipad-air", 820, 1180),
    ("ipad-pro", 1024, 1366),
    ("surface-pro-7", 912, 1368),
    ("surface-duo", 540, 720),
    ("galaxy-z-fold-5", 344, 882),
    ("asus-zenbook-fold", 853, 1280),
    ("samsung-galaxy-a51-71", 412, 914),
    ("nest-hub", 1024, 600),
    ("nest-hub-max", 1280, 800),
];

impl Viewport {
    /// The viewport of the device `id`, turned to `landscape` or portrait when
    /// that is said.
    pub fn preset(id: &str, landscape: Option<bool>) -> Option<Self> {
        let (id, width, height) = VIEWPORT_PRESETS.iter().find(|(known, ..)| *known == id)?;
        let turned = landscape.is_some_and(|landscape| landscape != (width > height));
        let (width, height) = if turned {
            (*height, *width)
        } else {
            (*width, *height)
        };
        Some(Self::Preset {
            width,
            height,
            preset_id: (*id).to_owned(),
        })
    }

    /// Its size in CSS pixels, none for one that fills the tab.
    pub fn size(&self) -> Option<(u32, u32)> {
        match self {
            Self::Fill => None,
            Self::Freeform { width, height } | Self::Preset { width, height, .. } => {
                Some((*width, *height))
            }
        }
    }

    /// Why a tab cannot take this size.
    pub fn check(&self) -> Option<String> {
        let (width, height) = self.size()?;
        let sides = MIN_VIEWPORT..=MAX_VIEWPORT;
        if !sides.contains(&width) || !sides.contains(&height) {
            return Some(format!(
                "Pass a width and height from {MIN_VIEWPORT} to {MAX_VIEWPORT}."
            ));
        }
        (width * height > MAX_VIEWPORT_AREA)
            .then(|| format!("Custom viewport area must not exceed {MAX_VIEWPORT_AREA} pixels."))
    }
}

/// The `prefers-color-scheme` a page sees.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum ColorScheme {
    /// tern's own theme, as with no agent about.
    #[default]
    System,
    Light,
    Dark,
}

/// A tab's state, and the thread's other tabs.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Status {
    /// This machine has a web view the tabs run on.
    pub available: bool,
    /// The tab is on the user's screen.
    pub visible: bool,
    /// The tab the rest is about, none while the thread has none.
    pub tab_id: Option<String>,
    pub url: Option<String>,
    pub title: Option<String>,
    pub loading: bool,
    /// Why the page that was asked for did not load.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub load_error: Option<LoadError>,
    pub viewport_setting: Viewport,
    /// The page's own size, in CSS pixels, once it is known.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub viewport: Option<Size>,
    pub color_scheme: ColorScheme,
    /// The page waits on it, and does nothing else until it is answered.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub dialog: Option<Dialog>,
    /// The values selected, after an [`Action::Select`].
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub selected: Option<Vec<String>>,
    pub tabs: Vec<Tab>,
}

/// What a page asks with `alert`, `confirm` or `prompt`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Dialog {
    #[serde(rename = "type")]
    pub kind: DialogKind,
    pub message: String,
    /// What a prompt starts with.
    pub default_value: String,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum DialogKind {
    Alert,
    Confirm,
    Prompt,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct LoadError {
    pub url: String,
    pub description: String,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct Size {
    pub width: u32,
    pub height: u32,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Tab {
    pub tab_id: String,
    pub url: Option<String>,
    pub title: Option<String>,
    pub visible: bool,
    /// For a window a page opened, such as a sign-in's, the tab of that page.
    /// The window closes with it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub opened_by: Option<String>,
}

/// A page as an agent reads it.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Snapshot {
    pub tab_id: String,
    pub url: String,
    pub title: String,
    pub loading: bool,
    /// The text on the page.
    pub visible_text: String,
    /// The page's elements, one to a line, indented by how they nest, with the
    /// `ref` a locator takes.
    pub accessibility_tree: String,
    /// What was cut to keep the answer short.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub omitted: Vec<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub screenshot: Option<Screenshot>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Screenshot {
    /// The PNG, in base64.
    pub data: String,
    /// Its size in pixels.
    pub width: u32,
    pub height: u32,
}

/// The tallest picture an [`Operation::Render`] takes, in CSS pixels.
pub const MAX_RENDER_HEIGHT: u32 = 4_000;

/// A page drawn by an [`Operation::Render`].
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Rendered {
    /// How tall the page is, in CSS pixels.
    pub content_height: u32,
    /// How much of it the picture shows, from its top.
    pub captured_height: u32,
    pub console_messages: Vec<ConsoleMessage>,
    /// One pixel to a CSS pixel.
    pub screenshot: Screenshot,
}

/// Something the page's scripts logged, or threw.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ConsoleMessage {
    pub level: ConsoleLevel,
    pub text: String,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum ConsoleLevel {
    Log,
    Info,
    Warning,
    Error,
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_path_cannot_change_the_host_a_port_names() {
        let port = |path: &str| Address::EnvironmentPort {
            port: 5173,
            https: false,
            path: Some(path.to_owned()),
        };
        assert_eq!(port("/settings?tab=account").check(), None);
        assert_eq!(port("").check(), None);
        assert!(port("@example.com/").check().is_some());
        assert!(port("80/").check().is_some());
    }

    #[test]
    fn a_device_turns_only_when_it_is_asked_to() {
        let size = |id, landscape| Viewport::preset(id, landscape).and_then(|found| found.size());
        assert_eq!(size("iphone-12-pro", None), Some((390, 844)));
        assert_eq!(size("iphone-12-pro", Some(true)), Some((844, 390)));
        assert_eq!(size("iphone-12-pro", Some(false)), Some((390, 844)));
        assert_eq!(size("nest-hub", Some(true)), Some((1024, 600)));
        assert_eq!(size("nest-hub", Some(false)), Some((600, 1024)));
        assert_eq!(size("unknown", None), None);
    }

    #[test]
    fn a_viewport_stays_within_what_a_tab_can_draw() {
        let freeform = |width, height| Viewport::Freeform { width, height }.check();
        assert_eq!(freeform(3_840, 2_160), None);
        assert!(freeform(3_840, 2_161).is_some());
        assert!(freeform(239, 800).is_some());
        assert_eq!(Viewport::Fill.check(), None);
    }
}
