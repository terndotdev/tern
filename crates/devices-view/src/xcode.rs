//! Finds the Xcode tern reads simulator art from, and checks one the user
//! chose. Each check may run a program or read the disk, so it runs off the
//! UI thread. The settings page shows the path in an [`XcodeSetting`].

use std::path::{Path, PathBuf};
use std::process::Command;

use gpui_kit::component::button::{Button, ButtonVariants as _};
use gpui_kit::component::input::{Input, InputEvent, InputState};
use gpui_kit::component::*;
use gpui_kit::*;
use tern_devices::xcode::{chrome_dirs, pick_developer_dir, xcode_app};

use crate::prefs;
use crate::text::t;

/// Settings checks for Xcode on startup even on Windows.
fn probe(tool: &str) -> Command {
    let mut command = Command::new(tool);
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt as _;
        command.creation_flags(0x0800_0000); // CREATE_NO_WINDOW
    }
    command.stdin(std::process::Stdio::null());
    command
}

/// The developer folder of the Xcode to use: the one the user chose, else
/// `DEVELOPER_DIR`, else the one `xcode-select` chose.
pub fn developer_dir(chosen: Option<&str>) -> Option<PathBuf> {
    let environment = std::env::var("DEVELOPER_DIR").ok();
    pick_developer_dir(chosen, environment.as_deref(), || {
        let output = probe("xcode-select").arg("-p").output().ok()?;
        output
            .status
            .success()
            .then(|| String::from_utf8(output.stdout).ok())?
    })
}

/// What a check of an Xcode found.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum XcodeCheck {
    /// An Xcode, and how many device frames it installed.
    Found {
        app: PathBuf,
        version: String,
        frames: usize,
    },
    /// An Xcode that installed no device frames.
    NoFrames { app: PathBuf },
    /// A path that is not an Xcode app.
    NotXcode(PathBuf),
    /// No Xcode is chosen, and none is selected on this Mac.
    Missing,
}

impl XcodeCheck {
    /// Whether tern can use it.
    pub fn is_xcode(&self) -> bool {
        matches!(self, XcodeCheck::Found { .. } | XcodeCheck::NoFrames { .. })
    }
}

/// Checks the Xcode with `developer_dir`.
pub fn check(developer_dir: Option<&Path>) -> XcodeCheck {
    let Some(developer_dir) = developer_dir else {
        return XcodeCheck::Missing;
    };
    let app = xcode_app(developer_dir).filter(|_| developer_dir.join("usr/bin/simctl").is_file());
    let Some(app) = app else {
        return XcodeCheck::NotXcode(developer_dir.to_path_buf());
    };
    let frames = chrome_dirs(developer_dir)
        .iter()
        .map(|dir| {
            std::fs::read_dir(dir)
                .map(|entries| {
                    entries
                        .flatten()
                        .filter(|entry| {
                            entry
                                .path()
                                .extension()
                                .is_some_and(|extension| extension == "devicechrome")
                        })
                        .count()
                })
                .unwrap_or(0)
        })
        .find(|count| *count > 0);
    match frames {
        Some(frames) => XcodeCheck::Found {
            version: version(&app).unwrap_or_default(),
            app,
            frames,
        },
        None => XcodeCheck::NoFrames { app },
    }
}

/// The version an Xcode app gives, such as `26.2`.
fn version(app: &Path) -> Option<String> {
    let plist = app.join("Contents/Info.plist");
    let output = probe("plutil")
        .args(["-extract", "CFBundleShortVersionString", "raw", "-o", "-"])
        .arg(&plist)
        .output()
        .ok()?;
    let version = String::from_utf8(output.stdout).ok()?;
    let version = version.trim();
    (output.status.success() && !version.is_empty()).then(|| version.to_owned())
}

#[cfg(target_os = "macos")]
/// The resources folder of the chrome bundle `identifier` that the Xcode
/// with `developer_dir` installed.
pub fn chrome_resources(developer_dir: &Path, identifier: &str) -> Option<PathBuf> {
    let bundle = tern_devices::xcode::chrome_bundle_name(identifier)?;
    chrome_dirs(developer_dir)
        .into_iter()
        .map(|dir| dir.join(&bundle).join("Contents/Resources"))
        .find(|resources| resources.join("chrome.json").is_file())
}

/// What the last check of the Xcode setting found, or `None` while one runs.
/// The settings page shows it.
#[derive(Default)]
pub struct XcodeStatus(pub Option<XcodeCheck>);

impl Global for XcodeStatus {}

/// Checks the Xcode the setting names, or finds one, and shows what it
/// found.
pub fn refresh(cx: &mut App) {
    let chosen = prefs::get(cx).xcode_path;
    show(chosen, false, cx);
}

/// Uses the Xcode at `path`, or finds one when `None`. A path that is not an
/// Xcode app is not kept, and the settings say so.
pub fn apply(path: Option<String>, cx: &mut App) {
    show(path, true, cx);
}

/// Asks for an Xcode app in macOS's picker, and uses it.
pub fn choose(cx: &mut App) {
    let paths = cx.prompt_for_paths(PathPromptOptions {
        // An app is a folder macOS shows as a file.
        files: true,
        directories: true,
        multiple: false,
        prompt: Some(
            crate::text::t(cx)
                .choose_ellipsis
                .trim_end_matches('…')
                .into(),
        ),
    });
    cx.spawn(async move |cx| {
        let Ok(Ok(Some(paths))) = paths.await else {
            return;
        };
        if let Some(path) = paths.into_iter().next() {
            cx.update(|cx| apply(Some(path.to_string_lossy().into_owned()), cx));
        }
    })
    .detach();
}

fn show(path: Option<String>, keep: bool, cx: &mut App) {
    cx.set_global(XcodeStatus(None));
    let checked = cx.background_executor().spawn({
        let path = path.clone();
        async move { check(developer_dir(path.as_deref()).as_deref()) }
    });
    cx.spawn(async move |cx| {
        let checked = checked.await;
        cx.update(|cx| {
            // Going back to automatic always holds, found or not.
            let usable = path.is_none() || checked.is_xcode();
            if keep && usable && prefs::get(cx).xcode_path != path {
                prefs::set_xcode_path(path, cx);
            }
            cx.set_global(XcodeStatus(Some(checked)));
        });
    })
    .detach();
}

/// The Xcode path's setting: a field to type it in, a picker, a way back
/// to automatic, and what tern found there.
pub struct XcodeSetting {
    /// The path the user types, empty for automatic.
    path: Entity<InputState>,
    _changes: [Subscription; 3],
}

impl XcodeSetting {
    pub fn new(window: &mut Window, cx: &mut Context<Self>) -> Self {
        let path = cx.new(|cx| {
            InputState::new(window, cx)
                .placeholder(t(cx).xcode_automatic)
                .default_value(prefs::get(cx).xcode_path.unwrap_or_default())
        });
        // The typed path is used once the user is done with it.
        let typing = cx.subscribe(&path, |_, input, event: &InputEvent, cx| {
            if let InputEvent::PressEnter { .. } | InputEvent::Blur = event {
                let typed = input.read(cx).value().trim().to_owned();
                let path = (!typed.is_empty()).then_some(typed);
                if path != prefs::get(cx).xcode_path {
                    apply(path, cx);
                }
            }
        });
        // An Xcode chosen in the picker or the device panel shows here, in
        // the page's language, unless the user is typing one.
        let changed = cx.observe_global_in::<prefs::Prefs>(window, |this, window, cx| {
            let path = prefs::get(cx).xcode_path.unwrap_or_default();
            this.path.update(cx, |input, cx| {
                input.set_placeholder(t(cx).xcode_automatic, window, cx);
                if !input.focus_handle(cx).is_focused(window) && input.value() != path {
                    input.set_value(path, window, cx);
                }
            });
            cx.notify();
        });
        let checked = cx.observe_global::<XcodeStatus>(|_, cx| cx.notify());
        refresh(cx);
        Self {
            path,
            _changes: [typing, changed, checked],
        }
    }
}

impl Render for XcodeSetting {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        setting(&self.path, cx)
    }
}

fn setting(input: &Entity<InputState>, cx: &App) -> Div {
    let t = t(cx);
    let theme = cx.theme();
    let automatic = prefs::get(cx).xcode_path.is_none();
    let status = cx
        .try_global::<XcodeStatus>()
        .and_then(|status| status.0.clone());
    let shown = |path: &std::path::Path| path.display().to_string();
    let (status, failed) = match &status {
        None => (t.xcode_checking.to_owned(), false),
        Some(XcodeCheck::Found {
            app,
            version,
            frames,
        }) => ((t.xcode_found)(version, &shown(app), *frames), false),
        Some(XcodeCheck::NoFrames { app }) => ((t.xcode_no_frames)(&shown(app)), true),
        Some(XcodeCheck::NotXcode(path)) => ((t.xcode_not_xcode)(&shown(path)), true),
        Some(XcodeCheck::Missing) => (t.xcode_missing.to_owned(), true),
    };
    v_flex()
        .w_full()
        .gap_2()
        .py_3()
        .border_b_1()
        .border_color(theme.border)
        .child(
            v_flex()
                .gap_0p5()
                .child(div().text_sm().font_medium().child(t.setting_xcode))
                .child(
                    div()
                        .text_xs()
                        .text_color(theme.muted_foreground)
                        .child(tern_ui::look::with_code(t.setting_xcode_help, cx)),
                ),
        )
        .child(
            h_flex()
                .gap_2()
                .child(div().flex_1().min_w_0().child(Input::new(input).small()))
                .child(
                    Button::new("choose-xcode")
                        .small()
                        .outline()
                        .label(t.choose_ellipsis)
                        .on_click(|_, _, cx| choose(cx)),
                )
                .child(
                    Button::new("automatic-xcode")
                        .small()
                        .ghost()
                        .label(t.reset_to_automatic)
                        .disabled(automatic)
                        .on_click(|_, _, cx| apply(None, cx)),
                ),
        )
        .child(
            div()
                .text_xs()
                .text_color(if failed {
                    theme.danger
                } else {
                    theme.muted_foreground
                })
                .child(status),
        )
}
