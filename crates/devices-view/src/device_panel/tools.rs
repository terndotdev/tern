//! The device's tools beside its screen, as upstream's `DeviceToolsPanel`:
//! the app in front, the device's settings, its accessibility frames, its
//! location, an app's permissions, a push notification and the event log.
//! It sits beside the device in a wide tab and over it in a narrow one. While
//! the device floats they have a tab of their own, [`DeviceTools`].

use std::collections::HashMap;
use std::time::Duration;

use gpui_kit::component::button::{Button, ButtonVariants as _};
use gpui_kit::component::input::{Input, InputEvent, InputState};
use gpui_kit::component::menu::{DropdownMenu as _, PopupMenuItem};
use gpui_kit::component::switch::Switch;
use gpui_kit::component::*;
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;
use tern_devices::hub::{EventLogEntry, FOREGROUND_SETTLE, append_event_log};
use tern_devices::server as device_server;
use tern_devices::tools::{
    COLOR_FILTERS, City, DEFAULT_PERMISSION, ORIENTATIONS, Relaunch, TEXT_SIZES, Tools, ToolsInput,
    coordinate_text, foreground_after_home, foreground_after_terminate, foreground_app,
    parse_location, permission_app, submitted,
};
use tern_protocol::device::{
    DeviceAction, DeviceAppearance, DeviceColorFilter, DeviceOrientation, DevicePermission,
    DevicePlatform, DeviceTextSize, DeviceToggle, LiquidGlass, PermissionDecision,
};
use tern_ui::banner::{self, Banner, Tone};
use tern_ui::look::{Lucide, Spinner};

use super::DevicePanel;
use crate::text::{RailStrings, ToolsStrings};

/// The panel's width, upstream's `w-72`.
pub(super) const TOOLS_WIDTH: f32 = 288.;
/// A choice's width, upstream's `w-40`, and the location preset's, `w-32`.
const SELECT_WIDTH: f32 = 160.;
const PRESET_WIDTH: f32 = 128.;
/// A field, upstream's `compact` input.
const FIELD_HEIGHT: f32 = 28.;
/// Upstream's `disabled:opacity-64`.
const DISABLED_OPACITY: f32 = 0.64;

/// The tools' own state while they show. Closing them drops it, as
/// upstream unmounts the panel.
pub(super) struct ToolsState {
    url: Entity<InputState>,
    launch: Entity<InputState>,
    latitude: Entity<InputState>,
    longitude: Entity<InputState>,
    permission_app: Entity<InputState>,
    push: Entity<InputState>,
    permission: DevicePermission,
    /// The placeholder each field shows, as last set.
    placeholders: HashMap<EntityId, SharedString>,
    /// The app in front as the hub tells it, once it did.
    hub_foreground: Option<Option<String>>,
    /// Reads the hub's stream of the app in front into `hub_foreground`.
    foreground_feed: Task<()>,
    event_log: Option<EventLog>,
    _inputs: Vec<Subscription>,
}

/// The event log while it is open. It streams only then.
struct EventLog {
    entries: Vec<EventLogEntry>,
    _feed: Task<()>,
}

/// A field with a button that sends it.
#[derive(Clone, Copy)]
enum Submit {
    Url,
    Launch,
    Push,
}

impl ToolsState {
    pub(super) fn new(
        panel: &DevicePanel,
        window: &mut Window,
        cx: &mut Context<DevicePanel>,
    ) -> Self {
        let field = |window: &mut Window, cx: &mut Context<DevicePanel>| {
            cx.new(|cx| InputState::new(window, cx))
        };
        let (url, launch, latitude, longitude, permission_app, push) = (
            field(window, cx),
            field(window, cx),
            field(window, cx),
            field(window, cx),
            field(window, cx),
            field(window, cx),
        );
        // Buttons follow what the fields hold, and Return sends a field
        // that has a button, as upstream's forms do.
        let mut inputs = Vec::new();
        for (input, submit) in [
            (&url, Some(Submit::Url)),
            (&launch, Some(Submit::Launch)),
            (&push, Some(Submit::Push)),
            (&latitude, None),
            (&longitude, None),
            (&permission_app, None),
        ] {
            inputs.push(cx.subscribe_in(
                input,
                window,
                move |this, _, event, window, cx| match event {
                    InputEvent::Change => cx.notify(),
                    InputEvent::PressEnter { .. } => {
                        if let Some(submit) = submit {
                            this.submit(submit, window, cx);
                        }
                    }
                    _ => {}
                },
            ));
        }
        Self {
            url,
            launch,
            latitude,
            longitude,
            permission_app,
            push,
            permission: DEFAULT_PERMISSION,
            placeholders: HashMap::new(),
            hub_foreground: None,
            foreground_feed: follow_foreground(panel, Duration::ZERO, cx),
            event_log: None,
            _inputs: inputs,
        }
    }
}

/// Reads the hub's stream of the app in front into the tools, from `after`
/// on.
///
/// The hub tells each stream an app only once, by its process, even when it
/// left the front and came back. A stream read anew tells the app in front
/// again, or nothing when none is.
fn follow_foreground(
    panel: &DevicePanel,
    after: Duration,
    cx: &mut Context<DevicePanel>,
) -> Task<()> {
    let Some(backend) = panel.backend.clone() else {
        return Task::ready(());
    };
    let (device, platform) = (panel.device.clone(), panel.platform);
    cx.spawn(async move |this, cx| {
        if !after.is_zero() {
            cx.background_executor().timer(after).await;
        }
        let mut feed = device_server::follow_foreground(&backend, &device, platform);
        while let Some(app) = feed.recv().await {
            let shown = this.update(cx, |this, cx| {
                if let Some(tools) = &mut this.tools {
                    tools.hub_foreground = Some(app);
                    cx.notify();
                }
            });
            if shown.is_err() {
                break;
            }
        }
    })
}

fn text_of(input: &Entity<InputState>, cx: &App) -> String {
    input.read(cx).value().to_string()
}

/// The tools of a device that floats, in a tab of their own.
pub struct DeviceTools {
    panel: Entity<DevicePanel>,
    /// Draws them again as the device's panel changes, which holds what they show.
    _changes: Subscription,
}

impl DeviceTools {
    pub fn new(panel: Entity<DevicePanel>, cx: &mut Context<Self>) -> Self {
        let changes = cx.observe(&panel, |_, _, cx| cx.notify());
        Self {
            panel,
            _changes: changes,
        }
    }

    /// What draws the device they are of.
    pub fn panel(&self) -> &Entity<DevicePanel> {
        &self.panel
    }
}

impl Render for DeviceTools {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let tools = self.panel.update(cx, |panel, cx| {
            if panel.tools.is_none() {
                panel.tools = Some(ToolsState::new(panel, window, cx));
            }
            panel.render_tools(window, cx)
        });
        div()
            .debug_selector(|| "device-tools-in-tab".into())
            .size_full()
            .children(tools)
    }
}

impl DevicePanel {
    /// Says whether the tools have a tab of their own. As that closes they do too, unless
    /// the device `shows_in_tab` again, which has them beside it then.
    pub fn set_tools_in_tab(&mut self, in_tab: bool, shows_in_tab: bool, cx: &mut Context<Self>) {
        if self.tools_in_tab != in_tab {
            self.tools_in_tab = in_tab;
            if !in_tab && !shows_in_tab {
                self.tools = None;
            }
            cx.notify();
        }
    }

    /// Whether the tools are open, beside the device or in their own tab.
    pub fn shows_tools(&self) -> bool {
        self.tools.is_some()
    }

    /// Opens the tools, or closes them when they show.
    pub(super) fn toggle_tools(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.tools = match self.tools.take() {
            Some(_) => None,
            None => Some(ToolsState::new(self, window, cx)),
        };
        cx.notify();
    }

    /// The app in front, from the hub or else the settings read.
    fn foreground(&self) -> Option<&str> {
        let hub = self
            .tools
            .as_ref()
            .and_then(|tools| tools.hub_foreground.as_ref())
            .map(Option::as_deref);
        foreground_app(hub, self.detail.as_ref())
    }

    /// Home was pressed, once or twice for the app switcher. A simulator's
    /// hub never says its app left the front, so no app is in front until
    /// the hub names one. The stream is read anew once the device settled,
    /// so that coming back to the same app is told again.
    pub(super) fn foreground_went_home(&mut self, cx: &mut Context<Self>) {
        let Some(tools) = &mut self.tools else {
            return;
        };
        let hub = foreground_after_home(self.platform, tools.hub_foreground.clone());
        if hub == tools.hub_foreground {
            return;
        }
        tools.hub_foreground = hub;
        let feed = follow_foreground(self, FOREGROUND_SETTLE, cx);
        if let Some(tools) = &mut self.tools {
            tools.foreground_feed = feed;
        }
        cx.notify();
    }

    /// Terminates `app_id`. Once the device did, the app is no longer in
    /// front, which the hub never says, and Terminate no longer offers it.
    fn terminate(&mut self, app_id: String, cx: &mut Context<Self>) {
        let action = DeviceAction::TerminateApp {
            app_id: app_id.clone(),
        };
        self.act_then(action, cx, move |this, cx| {
            if let Some(tools) = &mut this.tools {
                tools.hub_foreground =
                    foreground_after_terminate(tools.hub_foreground.take(), &app_id);
                cx.notify();
            }
        });
    }

    /// Relaunches `app_id`: the device terminates it, then launches it
    /// again, as one action that keeps the tools waiting until both ended.
    /// The app stays in front meanwhile, unlike after Terminate alone, so
    /// Relaunch keeps showing; [`Relaunch`] says when it left.
    fn relaunch(&mut self, app_id: String, cx: &mut Context<Self>) {
        let mut relaunch = Relaunch::new(app_id);
        let Some(terminated) = self.start_action(relaunch.terminate(), cx) else {
            return;
        };
        let task = cx.spawn(async move |this, cx| {
            let terminated = terminated.await;
            let Ok(launched) = this.update(cx, |this, cx| {
                let launch = relaunch.after_terminate(terminated.as_ref().map(|_| ()));
                let launch = match launch {
                    Some(launch) => {
                        // Terminate's failure, if any, gives way to the
                        // launch's answer, unless the launch cannot go.
                        this.pending = false;
                        let failed = match terminated {
                            Ok(detail) => {
                                this.detail = Some(detail);
                                None
                            }
                            Err(error) => Some(error),
                        };
                        let launch = this.start_action(launch, cx);
                        if launch.is_none() {
                            if let Some(error) = failed {
                                this.settings_error = Some(this.call_error(&error, cx));
                            }
                            cx.notify();
                        }
                        launch
                    }
                    None => {
                        this.finish_action(terminated, cx);
                        None
                    }
                };
                if launch.is_none() {
                    this.relaunch_ended(&relaunch, false, cx);
                }
                launch
            }) else {
                return;
            };
            let Some(launched) = launched else {
                return;
            };
            let launched = launched.await;
            let _ = this.update(cx, |this, cx| {
                let launched = this.finish_action(launched, cx);
                this.relaunch_ended(&relaunch, launched, cx);
            });
        });
        self.keep(task);
    }

    fn relaunch_ended(&mut self, relaunch: &Relaunch, launched: bool, cx: &mut Context<Self>) {
        if let Some(tools) = &mut self.tools {
            tools.hub_foreground = relaunch.foreground_after(tools.hub_foreground.take(), launched);
            cx.notify();
        }
    }

    fn tools_rules(&self) -> Tools {
        ToolsInput {
            platform: self.platform,
            settings: self.detail.as_ref().map(|detail| &detail.settings),
            // A device that is away takes nothing, which its own tab says over its screen.
            pending: self.pending || (self.tools_in_tab && self.waiting),
            foreground: self.foreground(),
        }
        .tools()
    }

    /// Sends what a field with a button holds, and empties it once the
    /// device took it.
    fn submit(&mut self, submit: Submit, window: &mut Window, cx: &mut Context<Self>) {
        let Some(tools) = &self.tools else {
            return;
        };
        if !self.tools_rules().enabled {
            return;
        }
        let input = match submit {
            Submit::Url => &tools.url,
            Submit::Launch => &tools.launch,
            Submit::Push => &tools.push,
        };
        let Some(text) = submitted(&text_of(input, cx)) else {
            return;
        };
        let action = match submit {
            Submit::Url => DeviceAction::OpenUrl { url: text },
            Submit::Launch => DeviceAction::LaunchApp { app_id: text },
            Submit::Push => {
                let Some(app) = self.foreground() else {
                    return;
                };
                DeviceAction::SendPush {
                    app_id: app.to_owned(),
                    payload: text,
                }
            }
        };
        let input = input.clone();
        self.act_clearing(action, input, window, cx);
    }

    fn set_location(&mut self, cx: &mut Context<Self>) {
        let Some(tools) = &self.tools else {
            return;
        };
        if let Some((latitude, longitude)) = parse_location(
            &text_of(&tools.latitude, cx),
            &text_of(&tools.longitude, cx),
        ) {
            self.act(
                DeviceAction::SetLocation {
                    latitude,
                    longitude,
                },
                cx,
            );
        }
    }

    fn set_preset(&mut self, city: City, window: &mut Window, cx: &mut Context<Self>) {
        let Some(tools) = &self.tools else {
            return;
        };
        let (latitude, longitude) = city.coordinates();
        tools.latitude.update(cx, |input, cx| {
            input.set_value(coordinate_text(latitude), window, cx)
        });
        tools.longitude.update(cx, |input, cx| {
            input.set_value(coordinate_text(longitude), window, cx)
        });
        self.act(
            DeviceAction::SetLocation {
                latitude,
                longitude,
            },
            cx,
        );
    }

    fn clear_location(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(tools) = &self.tools else {
            return;
        };
        for input in [&tools.latitude, &tools.longitude] {
            input.update(cx, |input, cx| input.set_value("", window, cx));
        }
        self.act(DeviceAction::ClearLocation, cx);
    }

    fn decide(&mut self, decision: PermissionDecision, cx: &mut Context<Self>) {
        let Some(tools) = &self.tools else {
            return;
        };
        let Some(app_id) = permission_app(&text_of(&tools.permission_app, cx), self.foreground())
        else {
            return;
        };
        let permission = tools.permission;
        self.act(
            DeviceAction::SetPermission {
                app_id,
                permission,
                decision,
            },
            cx,
        );
    }

    /// Opens the event log, which streams while it is open, or closes it.
    fn toggle_event_log(&mut self, cx: &mut Context<Self>) {
        let backend = self.backend.clone();
        let (device, platform) = (self.device.clone(), self.platform);
        let Some(tools) = &mut self.tools else {
            return;
        };
        if tools.event_log.take().is_none() {
            let feed = backend.map(|backend| {
                let mut feed = device_server::follow_event_log(&backend, &device, platform);
                cx.spawn(async move |this, cx| {
                    while let Some((entries, reset)) = feed.recv().await {
                        let shown = this.update(cx, |this, cx| {
                            if let Some(log) = this
                                .tools
                                .as_mut()
                                .and_then(|tools| tools.event_log.as_mut())
                            {
                                append_event_log(&mut log.entries, entries, reset);
                                cx.notify();
                            }
                        });
                        if shown.is_err() {
                            break;
                        }
                    }
                })
            });
            tools.event_log = Some(EventLog {
                entries: Vec::new(),
                _feed: feed.unwrap_or_else(|| Task::ready(())),
            });
        }
        cx.notify();
    }
}

/// A section: a muted heading over its rows, with a line under it unless
/// it is the last.
fn section(title: &'static str, last: bool, cx: &App) -> Div {
    let theme = cx.theme();
    v_flex()
        .gap_2()
        .px_3()
        .py_2p5()
        .when(!last, |this| this.border_b_1().border_color(theme.border))
        .child(
            div()
                .text_xs()
                .font_medium()
                .text_color(theme.muted_foreground)
                .child(title),
        )
}

/// A label on the left and its control on the right.
fn row(label: impl Into<SharedString>, control: impl IntoElement, cx: &App) -> Div {
    h_flex()
        .min_h_7()
        .items_center()
        .justify_between()
        .gap_3()
        .child(
            div()
                .flex_none()
                .text_xs()
                .text_color(cx.theme().muted_foreground)
                .child(label.into()),
        )
        .child(
            h_flex()
                .min_w_0()
                .items_center()
                .justify_end()
                .child(control),
        )
}

/// A small outline button, upstream's `xs` outline.
fn small_button(id: impl Into<ElementId>, label: &'static str, enabled: bool) -> Button {
    text_button(id, label, enabled).outline()
}

/// A button 24px tall with its label in 12px type, upstream's `xs` size.
/// A label set with `label` takes the button's 14px instead.
fn text_button(id: impl Into<ElementId>, label: &'static str, enabled: bool) -> Button {
    Button::new(id)
        .small()
        .child(div().text_xs().child(label))
        .disabled(!enabled)
}

/// A field, upstream's compact mono input, showing `placeholder`.
fn field(
    input: &Entity<InputState>,
    placeholder: &str,
    placeholders: &mut HashMap<EntityId, SharedString>,
    enabled: bool,
    window: &mut Window,
    cx: &mut App,
) -> Input {
    let shown = placeholders.get(&input.entity_id());
    if shown.is_none_or(|shown| shown.as_ref() != placeholder) {
        let placeholder = SharedString::from(placeholder.to_owned());
        placeholders.insert(input.entity_id(), placeholder.clone());
        input.update(cx, |input, cx| {
            input.set_placeholder(placeholder, window, cx)
        });
    }
    let theme = cx.theme();
    Input::new(input)
        .small()
        .h(px(FIELD_HEIGHT))
        .text_xs()
        .font_family(theme.mono_font_family.clone())
        .disabled(!enabled)
}

/// A choice of a few as upstream's segmented toggle group: the chosen one
/// raised, the rest muted.
fn segmented<T: Copy + PartialEq + 'static>(
    id: &'static str,
    options: [(T, &'static str); 2],
    current: Option<T>,
    enabled: bool,
    panel: WeakEntity<DevicePanel>,
    choose: fn(T) -> DeviceAction,
    cx: &App,
) -> AnyElement {
    let theme = cx.theme();
    let dark = theme.mode.is_dark();
    let (pressed_fill, hover_fill) = if dark {
        (theme.input.opacity(0.72), theme.input.opacity(0.32))
    } else {
        (theme.background, theme.background.opacity(0.55))
    };
    h_flex()
        .gap_0p5()
        .p_0p5()
        .rounded_lg()
        .bg(theme.input.opacity(0.4))
        .when(!enabled, |this| this.opacity(DISABLED_OPACITY))
        .children(
            options
                .into_iter()
                .enumerate()
                .map(|(index, (value, label))| {
                    let chosen = current == Some(value);
                    let panel = panel.clone();
                    div()
                        .id((id, index))
                        .h_6()
                        .px_2p5()
                        .flex()
                        .items_center()
                        .rounded_md()
                        .text_xs()
                        .font_medium()
                        .map(|this| {
                            if chosen {
                                this.bg(pressed_fill)
                                    .text_color(theme.foreground)
                                    .shadow_xs()
                            } else {
                                this.text_color(theme.muted_foreground)
                            }
                        })
                        .when(enabled, |this| {
                            this.cursor_pointer()
                                .when(!chosen, |this| {
                                    this.hover(|this| {
                                        this.bg(hover_fill).text_color(theme.foreground)
                                    })
                                })
                                .on_click(move |_, _, cx| {
                                    if !chosen {
                                        let _ = panel
                                            .update(cx, |this, cx| this.act(choose(value), cx));
                                    }
                                })
                        })
                        .child(label)
                }),
        )
        .into_any_element()
}

/// Upstream's `ChoiceSelect`: a select showing the current choice, or a
/// muted placeholder, with the choices in a menu.
#[allow(clippy::too_many_arguments)]
fn select<T: Copy + PartialEq + 'static>(
    id: &'static str,
    width: f32,
    anchor: Anchor,
    options: Vec<(T, &'static str)>,
    current: Option<T>,
    placeholder: &'static str,
    enabled: bool,
    pick: impl Fn(T, &mut Window, &mut App) + 'static,
    cx: &App,
) -> AnyElement {
    let theme = cx.theme();
    let shown = options
        .iter()
        .find(|(value, _)| Some(*value) == current)
        .map(|(_, label)| *label);
    let pick = std::rc::Rc::new(pick);
    Button::new(id)
        .outline()
        .small()
        .w(px(width))
        .px(px(7.))
        .disabled(!enabled)
        .child(
            h_flex()
                .w_full()
                .min_w_0()
                .items_center()
                .justify_between()
                .gap_1()
                .text_xs()
                .child(match shown {
                    Some(label) => div().truncate().child(label),
                    None => div()
                        .truncate()
                        .text_color(theme.muted_foreground)
                        .child(placeholder),
                })
                .child(
                    Icon::new(Lucide::ChevronDown)
                        .size_3p5()
                        .flex_none()
                        .text_color(theme.muted_foreground.opacity(0.7)),
                ),
        )
        .dropdown_menu_with_anchor(anchor, move |menu, _, _| {
            options
                .iter()
                .fold(menu.min_w(px(width)), |menu, &(value, label)| {
                    let pick = pick.clone();
                    menu.item(
                        PopupMenuItem::new(label)
                            .checked(Some(value) == current)
                            .on_click(move |_, window, cx| {
                                if Some(value) != current {
                                    pick(value, window, cx)
                                }
                            }),
                    )
                })
        })
        .into_any_element()
}

fn text_sizes(r: &RailStrings) -> Vec<(DeviceTextSize, &'static str)> {
    TEXT_SIZES
        .into_iter()
        .zip([
            r.text_small,
            r.text_default,
            r.text_large,
            r.text_extra_large,
        ])
        .collect()
}

fn color_filters(s: &ToolsStrings) -> Vec<(DeviceColorFilter, &'static str)> {
    COLOR_FILTERS
        .into_iter()
        .zip([
            s.filter_none,
            s.grayscale,
            s.red_green,
            s.green_red,
            s.blue_yellow,
        ])
        .collect()
}

fn orientations(s: &ToolsStrings) -> Vec<(DeviceOrientation, &'static str)> {
    ORIENTATIONS
        .into_iter()
        .zip([
            s.portrait,
            s.landscape_left,
            s.upside_down,
            s.landscape_right,
        ])
        .collect()
}

fn permission_label(
    permission: DevicePermission,
    platform: DevicePlatform,
    s: &ToolsStrings,
) -> &'static str {
    match permission {
        DevicePermission::Camera => s.camera,
        DevicePermission::Microphone => s.microphone,
        DevicePermission::Photos => s.photos,
        DevicePermission::Contacts => s.contacts,
        DevicePermission::Calendar => s.calendar,
        DevicePermission::Reminders => s.reminders,
        DevicePermission::Location => s.location_permission,
        DevicePermission::Notifications => s.notifications,
        DevicePermission::Motion if platform == DevicePlatform::Android => s.physical_activity,
        DevicePermission::Motion => s.motion,
        DevicePermission::MediaLibrary => s.media_library,
        DevicePermission::FaceId => s.face_id,
    }
}

fn city_label(city: City, s: &ToolsStrings) -> &'static str {
    match city {
        City::SanFrancisco => s.san_francisco,
        City::NewYork => s.new_york,
        City::London => s.london,
        City::Stockholm => s.stockholm,
        City::Tokyo => s.tokyo,
    }
}

fn toggle_label(toggle: DeviceToggle, s: &ToolsStrings) -> &'static str {
    match toggle {
        DeviceToggle::ReduceMotion => s.reduce_motion,
        DeviceToggle::IncreaseContrast => s.increase_contrast,
        DeviceToggle::ReduceTransparency => s.reduce_transparency,
        DeviceToggle::ShowBorders => s.show_borders,
        DeviceToggle::VoiceOver => "VoiceOver",
        DeviceToggle::NetworkEnabled => s.network,
    }
}

impl DevicePanel {
    /// The tools panel: its header, then its sections in a column that
    /// scrolls.
    pub(super) fn render_tools(
        &mut self,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Option<Div> {
        let tools = self.tools.as_ref()?;
        let t = crate::text::t(cx);
        let s = t.tools;
        let r = t.rail;
        let rules = self.tools_rules();
        let enabled = rules.enabled;
        let settings = self.detail.as_ref().map(|detail| detail.settings.clone());
        let foreground = self.foreground().map(str::to_owned);
        let panel = cx.weak_entity();
        let theme = cx.theme().clone();
        let (url, launch, latitude, longitude, permission_input, push) = (
            tools.url.clone(),
            tools.launch.clone(),
            tools.latitude.clone(),
            tools.longitude.clone(),
            tools.permission_app.clone(),
            tools.push.clone(),
        );
        let permission = tools.permission;
        let event_log = tools.event_log.as_ref().map(|log| log.entries.clone());
        let mut placeholders = self
            .tools
            .as_mut()
            .map(|tools| std::mem::take(&mut tools.placeholders))
            .unwrap_or_default();
        let placeholders = &mut placeholders;

        let header = h_flex()
            .flex_none()
            .h_9()
            .items_center()
            .gap_2()
            .px_3()
            .border_b_1()
            .border_color(theme.border)
            .child(div().text_sm().font_medium().child(s.title))
            .when(self.pending, |this| {
                this.child(Spinner::new().small().color(theme.muted_foreground))
            })
            .child(div().flex_1())
            // A tab of their own has its close button.
            .when(!self.tools_in_tab, |this| {
                this.child(
                    Button::new("device-tools-close")
                        .ghost()
                        .small()
                        .icon(Lucide::X)
                        .tooltip(s.close)
                        .on_click(cx.listener(|this, _, window, cx| this.toggle_tools(window, cx))),
                )
            });

        let mut body = div()
            .id("device-tools-body")
            .flex_1()
            .min_h_0()
            .overflow_y_scroll()
            .flex()
            .flex_col();
        // Why a setting failed lies over the top of the sections, so they
        // stay where they are when it comes and goes.
        let error = self.settings_error.clone().map(|error| {
            banner::layer().child(
                Banner::new("device-tools-error", Tone::Danger, error).on_dismiss(
                    t.dismiss,
                    cx.listener(|this, _, _, cx| this.dismiss_settings_error(cx)),
                ),
            )
        });
        let away = self.tools_in_tab && self.waiting;
        let waits = if away {
            Some(t.reconnecting)
        } else {
            (self.settings_error.is_none() && self.detail.is_none()).then_some(s.reading)
        };
        if let Some(waits) = waits {
            body = body.child(
                h_flex()
                    .items_center()
                    .gap_2()
                    .px_3()
                    .py_3()
                    .text_xs()
                    .text_color(theme.muted_foreground)
                    .child(Spinner::new().small().color(theme.muted_foreground))
                    .child(waits),
            );
        }
        if let Some(diagnostics) = self.host_diagnostics.clone() {
            body = body.child(
                section(s.host_diagnostics, false, cx).child(
                    div()
                        .text_xs()
                        .text_color(theme.muted_foreground)
                        .whitespace_normal()
                        .child(diagnostics),
                ),
            );
        }

        // App.
        let mut app = section(s.app, false, cx).child(row(
            s.foreground,
            div()
                .truncate()
                .text_xs()
                .font_family(theme.mono_font_family.clone())
                .child(foreground.clone().unwrap_or_else(|| "-".into())),
            cx,
        ));
        if let Some(app_id) = foreground.clone() {
            let relaunch = app_id.clone();
            app = app.child(
                h_flex()
                    .gap_1p5()
                    .child(
                        small_button("device-terminate", s.terminate, enabled).on_click(
                            cx.listener(move |this, _, _, cx| this.terminate(app_id.clone(), cx)),
                        ),
                    )
                    .child(
                        small_button("device-relaunch", s.relaunch, enabled).on_click(
                            cx.listener(move |this, _, _, cx| this.relaunch(relaunch.clone(), cx)),
                        ),
                    ),
            );
        }
        let launch_placeholder = if rules.simulator {
            s.bundle_placeholder
        } else {
            s.package_placeholder
        };
        for (id, input, placeholder, action, submit) in [
            (
                "device-open-url",
                &url,
                s.url_placeholder,
                s.open,
                Submit::Url,
            ),
            (
                "device-launch",
                &launch,
                launch_placeholder,
                s.launch,
                Submit::Launch,
            ),
        ] {
            app = app.child(self.submit_row(
                id,
                input,
                placeholder,
                placeholders,
                action,
                enabled,
                submit,
                window,
                cx,
            ));
        }
        body = body.child(app);

        // Simulator or emulator.
        let mut device = section(
            if rules.simulator {
                s.simulator
            } else {
                s.emulator
            },
            false,
            cx,
        )
        .child(row(
            s.appearance,
            segmented(
                "device-tools-appearance",
                [
                    (DeviceAppearance::Light, s.light),
                    (DeviceAppearance::Dark, s.dark),
                ],
                settings.as_ref().and_then(|settings| settings.appearance),
                enabled,
                panel.clone(),
                |value| DeviceAction::SetAppearance { value },
                cx,
            ),
            cx,
        ))
        .child(row(
            s.text_size,
            {
                let panel = panel.clone();
                select(
                    "device-tools-text-size",
                    SELECT_WIDTH,
                    Anchor::TopRight,
                    text_sizes(r),
                    settings.as_ref().and_then(|settings| settings.text_size),
                    s.unknown,
                    enabled,
                    move |value, _, cx| {
                        let _ = panel.update(cx, |this, cx| {
                            this.act(DeviceAction::SetTextSize { value }, cx)
                        });
                    },
                    cx,
                )
            },
            cx,
        ));
        if let Some(glass_enabled) = rules.liquid_glass {
            device = device.child(row(
                "Liquid Glass",
                segmented(
                    "device-tools-glass",
                    [
                        (LiquidGlass::Clear, s.clear_glass),
                        (LiquidGlass::Tinted, s.tinted_glass),
                    ],
                    settings.as_ref().and_then(|settings| settings.liquid_glass),
                    glass_enabled,
                    panel.clone(),
                    |value| DeviceAction::SetLiquidGlass { value },
                    cx,
                ),
                cx,
            ));
        }
        if rules.color_filter {
            let panel = panel.clone();
            device = device.child(row(
                s.color_filter,
                select(
                    "device-tools-color-filter",
                    SELECT_WIDTH,
                    Anchor::TopRight,
                    color_filters(s),
                    settings.as_ref().and_then(|settings| settings.color_filter),
                    s.unknown,
                    enabled,
                    move |value, _, cx| {
                        let _ = panel.update(cx, |this, cx| {
                            this.act(DeviceAction::SetColorFilter { value }, cx)
                        });
                    },
                    cx,
                ),
                cx,
            ));
        }
        if rules.orientation {
            let panel = panel.clone();
            device = device.child(row(
                s.orientation,
                select(
                    "device-tools-orientation",
                    SELECT_WIDTH,
                    Anchor::TopRight,
                    orientations(s),
                    None,
                    s.rotate_to,
                    enabled,
                    move |value, _, cx| {
                        let _ = panel.update(cx, |this, cx| {
                            this.act(DeviceAction::SetOrientation { value }, cx)
                        });
                    },
                    cx,
                ),
                cx,
            ));
        }
        for switch in &rules.switches {
            let setting = switch.setting;
            device = device.child(row(
                toggle_label(setting, s),
                Switch::new(SharedString::from(format!("device-tools-{setting:?}")))
                    .small()
                    .checked(switch.on)
                    .disabled(!switch.enabled)
                    .on_click(cx.listener(move |this, on: &bool, _, cx| {
                        this.act(
                            DeviceAction::SetToggle {
                                setting,
                                value: *on,
                            },
                            cx,
                        )
                    })),
                cx,
            ));
        }
        body = body.child(device);

        // Accessibility.
        body = body.child(
            section(s.accessibility, false, cx)
                .child(row(
                    s.overlay_frames,
                    Switch::new("device-tools-ax")
                        .small()
                        .checked(self.ax_overlay.is_some())
                        .disabled(self.backend.is_none())
                        .on_click(
                            cx.listener(|this, on: &bool, _, cx| this.set_ax_overlay(*on, cx)),
                        ),
                    cx,
                ))
                .when(
                    self.ax_overlay
                        .as_ref()
                        .is_some_and(|overlay| overlay.failed()),
                    |section| {
                        section.child(
                            div()
                                .text_xs()
                                .text_color(theme.danger)
                                .child(s.frames_unavailable),
                        )
                    },
                ),
        );

        // Location.
        let location_valid =
            parse_location(&text_of(&latitude, cx), &text_of(&longitude, cx)).is_some();
        let preset = {
            let panel = panel.clone();
            select(
                "device-tools-preset",
                PRESET_WIDTH,
                Anchor::TopLeft,
                City::ALL
                    .into_iter()
                    .map(|city| (city, city_label(city, s)))
                    .collect(),
                None,
                s.preset,
                enabled,
                move |city, window, cx| {
                    let _ = panel.update(cx, |this, cx| this.set_preset(city, window, cx));
                },
                cx,
            )
        };
        body = body.child(
            section(s.location, false, cx)
                .child(
                    h_flex()
                        .gap_1p5()
                        .child(
                            field(&latitude, s.latitude, placeholders, enabled, window, cx)
                                .flex_1()
                                .min_w_0(),
                        )
                        .child(
                            field(&longitude, s.longitude, placeholders, enabled, window, cx)
                                .flex_1()
                                .min_w_0(),
                        ),
                )
                .child(
                    h_flex()
                        .flex_wrap()
                        .items_center()
                        .gap_1p5()
                        .child(preset)
                        .child(
                            small_button(
                                "device-tools-set-location",
                                s.set,
                                enabled && location_valid,
                            )
                            .on_click(cx.listener(|this, _, _, cx| this.set_location(cx))),
                        )
                        .when(rules.clear_location, |this| {
                            this.child(
                                text_button("device-tools-clear-location", s.clear, enabled)
                                    .ghost()
                                    .on_click(cx.listener(|this, _, window, cx| {
                                        this.clear_location(window, cx)
                                    })),
                            )
                        }),
                ),
        );

        // Permissions.
        let decided_app = permission_app(&text_of(&permission_input, cx), foreground.as_deref());
        let decide_enabled = enabled && decided_app.is_some();
        let permission_select = {
            let panel = panel.clone();
            select(
                "device-tools-permission",
                SELECT_WIDTH,
                Anchor::TopRight,
                rules
                    .permissions
                    .iter()
                    .map(|&permission| (permission, permission_label(permission, self.platform, s)))
                    .collect(),
                Some(permission),
                s.unknown,
                enabled,
                move |value, _, cx| {
                    let _ = panel.update(cx, |this, cx| {
                        if let Some(tools) = &mut this.tools {
                            tools.permission = value;
                            cx.notify();
                        }
                    });
                },
                cx,
            )
        };
        let mut decisions = Vec::new();
        for (id, label, decision) in [
            ("device-tools-grant", s.grant, PermissionDecision::Grant),
            ("device-tools-revoke", s.revoke, PermissionDecision::Revoke),
        ] {
            decisions.push(
                small_button(id, label, decide_enabled)
                    .on_click(cx.listener(move |this, _, _, cx| this.decide(decision, cx))),
            );
        }
        let permissions_last = !rules.simulator;
        body = body.child(
            section(s.permissions, permissions_last, cx)
                .child(field(
                    &permission_input,
                    foreground.as_deref().unwrap_or(s.app_id),
                    placeholders,
                    enabled,
                    window,
                    cx,
                ))
                .child(
                    h_flex()
                        .flex_wrap()
                        .items_center()
                        .gap_1p5()
                        .child(permission_select)
                        .children(decisions)
                        .when(rules.reset_permission, |this| {
                            this.child(
                                text_button("device-tools-reset", s.reset, decide_enabled)
                                    .ghost()
                                    .on_click(cx.listener(|this, _, _, cx| {
                                        this.decide(PermissionDecision::Reset, cx)
                                    })),
                            )
                        }),
                ),
        );

        // Push notification, on a simulator.
        if let Some(push_enabled) = rules.push {
            body = body.child(
                section(s.push, false, cx)
                    .child(self.submit_row(
                        "device-tools-push",
                        &push,
                        s.alert_text,
                        placeholders,
                        s.send,
                        push_enabled,
                        Submit::Push,
                        window,
                        cx,
                    ))
                    .when(foreground.is_none(), |this| {
                        this.child(
                            div()
                                .text_xs()
                                .text_color(theme.muted_foreground)
                                .child(s.open_app_first),
                        )
                    }),
            );
        }

        // Event log, on a simulator whose hub can be read.
        if rules.event_log && self.backend.is_some() {
            let open = event_log.is_some();
            body = body.child(
                h_flex()
                    .id("device-tools-event-log")
                    .w_full()
                    .items_center()
                    .gap_1p5()
                    .px_3()
                    .py_2p5()
                    .border_b_1()
                    .border_color(theme.border)
                    .text_xs()
                    .font_medium()
                    .text_color(theme.muted_foreground)
                    .cursor_pointer()
                    .on_click(cx.listener(|this, _, _, cx| this.toggle_event_log(cx)))
                    .child(s.event_log)
                    .child(div().flex_1())
                    .child(
                        Icon::new(if open {
                            Lucide::ChevronUp
                        } else {
                            Lucide::ChevronDown
                        })
                        .size_3p5(),
                    ),
            );
            if let Some(entries) = event_log {
                body = body.child(event_log_list(entries, s, &theme));
            }
        }

        let placeholders = std::mem::take(placeholders);
        if let Some(tools) = &mut self.tools {
            tools.placeholders = placeholders;
        }
        Some(
            v_flex()
                .h_full()
                .min_h_0()
                .text_sm()
                .bg(theme.background)
                .border_color(theme.border)
                .child(header)
                .child(
                    div()
                        .relative()
                        .flex_1()
                        .min_h_0()
                        .flex()
                        .flex_col()
                        .child(body)
                        .children(error),
                ),
        )
    }

    /// A field and the button that sends it, upstream's `SubmitRow`.
    #[allow(clippy::too_many_arguments)]
    fn submit_row(
        &self,
        id: &'static str,
        input: &Entity<InputState>,
        placeholder: &'static str,
        placeholders: &mut HashMap<EntityId, SharedString>,
        action: &'static str,
        enabled: bool,
        submit: Submit,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Div {
        let has_text = submitted(&text_of(input, cx)).is_some();
        h_flex()
            .gap_1p5()
            .child(
                field(input, placeholder, placeholders, enabled, window, cx)
                    .flex_1()
                    .min_w_0(),
            )
            .child(
                small_button(id, action, enabled && has_text).on_click(
                    cx.listener(move |this, _, window, cx| this.submit(submit, window, cx)),
                ),
            )
    }
}

/// The event log's entries, the newest last, as upstream's list: the time
/// and what happened, in small mono type.
fn event_log_list(
    entries: Vec<EventLogEntry>,
    s: &ToolsStrings,
    theme: &Theme,
) -> impl IntoElement {
    div()
        .id("device-tools-event-entries")
        // The column it sits in scrolls; the list keeps its own height.
        .flex_none()
        .max_h(px(256.))
        .overflow_y_scroll()
        .px_3()
        .py_2()
        .font_family(theme.mono_font_family.clone())
        .text_size(px(10.))
        .line_height(relative(1.625))
        .map(|this| {
            if entries.is_empty() {
                this.child(div().text_color(theme.muted_foreground).child(s.no_events))
            } else {
                this.children(entries.into_iter().map(|entry| {
                    h_flex()
                        .gap_2()
                        .child(
                            div()
                                .flex_none()
                                .text_color(theme.muted_foreground)
                                .child(entry.clock().to_owned()),
                        )
                        .child(div().min_w_0().truncate().child(entry.summary))
                }))
            }
        })
}
