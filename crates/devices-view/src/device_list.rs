//! The device tab before a device shows: the server's simulators, emulators
//! and phones, grouped by platform, to start, open or stop, with what the
//! hosts warn about.
//!
//! Ported from `upstream/apps/web/src/components/device/DevicePanel.tsx` and
//! `DeviceLoadingView.tsx`.

use std::collections::{HashMap, HashSet};
use std::rc::Rc;

use gpui_kit::component::button::{Button, ButtonVariants as _};
use gpui_kit::component::*;
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;
use tern_devices::{
    self as devices, DeviceKey, Diagnostic, KnownReason, PlatformCheck, known_reason,
};
use tern_protocol::device::{
    ActionUnavailable, BootFailure, DeviceError, DeviceListInput, DeviceOpenInput, DevicePlatform,
    DeviceServiceState, DeviceShutdownInput, DeviceSummary, HostKind, HostStatus, OperationFailure,
};
use tern_protocol::ids::ThreadId;

use crate::text::{DeviceStrings, t};
use tern_backend::Backend;
use tern_devices::server::{self as device_server, DeviceCall, DeviceCallError};
use tern_ui::banner::{self, Banner, Tone};
use tern_ui::look::{self, Lucide, SkeletonShape};

/// Opens the setup of the server's devices. The list calls it rather than
/// dispatching an action, which reaches the workspace only from its focus.
pub type SetUpDevices = Rc<dyn Fn(&mut Window, &mut App)>;

/// What the list asks of the workspace.
pub enum DeviceListEvent {
    /// The server opened the device for the thread, at the user's pick.
    Opened(ThreadId, DeviceKey),
    /// The user picked a device that the thread has open already.
    Shown(ThreadId, DeviceKey),
    /// The user turned the device off, so nothing waits for it to restart.
    Stopped(DeviceKey),
}

impl EventEmitter<DeviceListEvent> for DeviceList {}

/// A device the user asked to open, and the thread it opens for.
struct Opening {
    thread: ThreadId,
    device: DeviceSummary,
}

#[derive(Debug, PartialEq, Eq)]
enum Body {
    FirstRead,
    Action,
    List,
}

fn body(loaded: bool, opening: bool, busy: bool) -> Body {
    if opening || busy {
        Body::Action
    } else if !loaded {
        Body::FirstRead
    } else {
        Body::List
    }
}

pub struct DeviceList {
    set_up: SetUpDevices,
    backend: Option<Backend>,
    state: DeviceServiceState,
    /// Whether the server sent its devices yet.
    loaded: bool,
    refreshing: bool,
    thread: Option<ThreadId>,
    opening: Option<Opening>,
    /// Why the last open failed, by the thread it was for.
    error: Option<(ThreadId, SharedString)>,
    stopping: HashSet<DeviceKey>,
    stop_error: Option<SharedString>,
    retrying: HashSet<String>,
    /// The warnings the user put away, by host, until their cause changes.
    dismissed: HashMap<String, String>,
    /// The hosts whose warning shows its details.
    detailed: HashSet<String>,
    /// The devices starting when the user put their banner away, which
    /// stays away until another starts.
    booting_hidden: Option<String>,
    _tasks: Vec<Task<()>>,
}

impl DeviceList {
    /// A list whose setup button calls `set_up`.
    pub fn new(set_up: SetUpDevices) -> Self {
        Self {
            set_up,
            backend: None,
            state: DeviceServiceState::default(),
            loaded: false,
            refreshing: false,
            thread: None,
            opening: None,
            error: None,
            stopping: HashSet::new(),
            stop_error: None,
            retrying: HashSet::new(),
            dismissed: HashMap::new(),
            detailed: HashSet::new(),
            booting_hidden: None,
            _tasks: Vec::new(),
        }
    }

    /// Takes the server's devices and the thread on screen.
    pub fn set(
        &mut self,
        backend: Option<Backend>,
        state: Option<&DeviceServiceState>,
        thread: Option<ThreadId>,
        cx: &mut Context<Self>,
    ) {
        self.backend = backend;
        self.loaded = state.is_some();
        self.state = state.cloned().unwrap_or_default();
        self.thread = thread;
        cx.notify();
    }

    /// Lists the devices again, as upstream does each time the tab shows.
    pub fn probe(&mut self, cx: &mut Context<Self>) {
        if self.loaded && self.state.host_status != HostStatus::Disabled {
            self.call(
                DeviceCall::List(DeviceListInput::default()),
                cx,
                |_, _, _| {},
            );
        }
    }

    fn refresh(&mut self, cx: &mut Context<Self>) {
        if self.backend.is_none() || self.refreshing {
            return;
        }
        self.refreshing = true;
        cx.notify();
        self.call(
            DeviceCall::List(DeviceListInput::default()),
            cx,
            |this, _, _| {
                this.refreshing = false;
            },
        );
    }

    /// Sends `call`, and hands its answer to `done` on the UI thread.
    fn call(
        &mut self,
        call: DeviceCall,
        cx: &mut Context<Self>,
        done: impl FnOnce(&mut Self, Result<(), DeviceCallError>, &mut Context<Self>) + 'static,
    ) {
        if let Some(backend) = &self.backend {
            let answer = device_server::call(backend, call);
            self.wait_for(answer, cx, done);
        }
    }

    /// Hands `answer` to `done` on the UI thread.
    fn wait_for<T: 'static>(
        &mut self,
        answer: impl Future<Output = Result<T, DeviceCallError>> + 'static,
        cx: &mut Context<Self>,
        done: impl FnOnce(&mut Self, Result<T, DeviceCallError>, &mut Context<Self>) + 'static,
    ) {
        self._tasks.retain(|task| !task.is_ready());
        self._tasks.push(cx.spawn(async move |this, cx| {
            let result = answer.await;
            let _ = this.update(cx, |this, cx| {
                done(this, result, cx);
                cx.notify();
            });
        }));
    }

    /// Whether the thread on screen has `device` open.
    fn is_open_here(&self, device: &DeviceKey) -> bool {
        self.thread.as_ref().is_some_and(|thread| {
            devices::open_on(&self.state, thread)
                .any(|session| DeviceKey::of_session(session) == *device)
        })
    }

    fn open(&mut self, device: DeviceSummary, cx: &mut Context<Self>) {
        let (Some(thread), Some(backend)) = (self.thread.clone(), &self.backend) else {
            return;
        };
        let key = DeviceKey::of(&device);
        if self.is_open_here(&key) {
            // Asking the server to open it again would make it the user's, and
            // close it there with its tab.
            cx.emit(DeviceListEvent::Shown(thread, key));
            return;
        }
        let input = DeviceOpenInput {
            thread_id: thread.clone(),
            host_id: device.host_id.clone(),
            device_id: device.id.clone(),
            platform: device.platform,
        };
        let answer = device_server::open(backend, input);
        let name = device.name.clone();
        self.error = None;
        self.opening = Some(Opening {
            thread: thread.clone(),
            device,
        });
        self.wait_for(answer, cx, move |this, result, cx| {
            this.opening = None;
            match result {
                Ok(open) => cx.emit(DeviceListEvent::Opened(thread, open)),
                Err(error) => {
                    let text = error_text(&error, &name, t(cx).devices);
                    this.error = Some((thread, text.into()));
                }
            }
        });
    }

    fn stop(&mut self, devices: Vec<DeviceSummary>, cx: &mut Context<Self>) {
        self.stop_error = None;
        for device in devices {
            let key = DeviceKey::of(&device);
            if !self.stopping.insert(key.clone()) {
                continue;
            }
            cx.emit(DeviceListEvent::Stopped(key.clone()));
            let input = DeviceShutdownInput {
                host_id: device.host_id.clone(),
                device_id: device.id.clone(),
                platform: device.platform,
            };
            self.call(DeviceCall::Shutdown(input), cx, move |this, result, cx| {
                this.stopping.remove(&key);
                if let Err(error) = result {
                    let text = error_text(&error, &device.name, t(cx).devices);
                    this.stop_error = Some(text.into());
                }
            });
        }
    }

    fn retry(&mut self, host: String, cx: &mut Context<Self>) {
        self.retrying.insert(host.clone());
        let input = DeviceListInput {
            retry_host_id: Some(host.clone()),
        };
        self.call(DeviceCall::List(input), cx, move |this, _, _| {
            this.retrying.remove(&host);
        });
    }

    fn host_label(&self, host_id: &str, cx: &App) -> String {
        host_label(&self.state, host_id, cx)
    }

    /// A warning a ready host raised about its last listing.
    fn render_diagnostic(&self, diagnostic: &Diagnostic, cx: &mut Context<Self>) -> AnyElement {
        let strings = t(cx).devices;
        let theme = cx.theme();
        let label = match self.state.host(&diagnostic.host_id).map(|host| host.kind) {
            Some(HostKind::Local) => strings.this_machine.to_owned(),
            _ => diagnostic.label.clone(),
        };
        let names: Vec<&str> = diagnostic.incomplete.iter().map(|p| p.name()).collect();
        let text = match names[..] {
            [first, second, ..] => (strings.lists_incomplete)(first, second, &label),
            [platform] => (strings.list_incomplete)(platform, &label),
            [] => (strings.discovery_warning)(&label),
        };
        let host = diagnostic.host_id.clone();
        let cause = format!("{names:?}\u{0}{}", diagnostic.detail);
        let retrying = self.retrying.contains(&host);
        let detailed = self.detailed.contains(&host);
        v_flex()
            .border_b_1()
            .border_color(theme.border)
            .px_3()
            .py_1()
            .text_xs()
            .text_color(theme.muted_foreground)
            .child(
                h_flex()
                    .gap_2()
                    .items_center()
                    .child(
                        Icon::new(Lucide::CircleAlert)
                            .size_3p5()
                            .flex_none()
                            .text_color(theme.warning),
                    )
                    .child(div().flex_1().min_w_0().child(text))
                    .when(!names.is_empty(), |this| {
                        let host = host.clone();
                        this.child(
                            Button::new(ElementId::Name(format!("retry-{host}").into()))
                                .ghost()
                                .xsmall()
                                .label(if retrying {
                                    strings.retrying
                                } else {
                                    strings.retry
                                })
                                .disabled(retrying)
                                .on_click(
                                    cx.listener(move |this, _, _, cx| this.retry(host.clone(), cx)),
                                ),
                        )
                    })
                    .child({
                        let host = host.clone();
                        Button::new(ElementId::Name(format!("details-{host}").into()))
                            .ghost()
                            .xsmall()
                            .label(strings.details)
                            .selected(detailed)
                            .on_click(cx.listener(move |this, _, _, cx| {
                                if !this.detailed.remove(&host) {
                                    this.detailed.insert(host.clone());
                                }
                                cx.notify();
                            }))
                    })
                    .child(
                        look::row_icon_button(
                            ElementId::Name(format!("dismiss-{host}").into()),
                            IconName::Close,
                            t(cx).dismiss,
                        )
                        .on_click(cx.listener(move |this, _, _, cx| {
                            this.detailed.remove(&host);
                            this.dismissed.insert(host.clone(), cause.clone());
                            cx.notify();
                        })),
                    ),
            )
            .when(detailed, |this| {
                this.child(
                    div()
                        .pl(px(22.))
                        .pb_1()
                        .font_family(theme.mono_font_family.clone())
                        .whitespace_normal()
                        .child(diagnostic.detail.clone()),
                )
            })
            .into_any_element()
    }

    /// A failure the user can put away, over the top of the list.
    fn render_notice(
        &self,
        id: &'static str,
        text: SharedString,
        dismiss: impl Fn(&mut Self) + 'static,
        cx: &mut Context<Self>,
    ) -> Banner {
        Banner::new(id, Tone::Danger, text).on_dismiss(
            t(cx).dismiss,
            cx.listener(move |this, _, _, cx| {
                dismiss(this);
                cx.notify();
            }),
        )
    }

    fn render_row(&self, device: &DeviceSummary, cx: &mut Context<Self>) -> AnyElement {
        let strings = t(cx).devices;
        let theme = cx.theme();
        let key = DeviceKey::of(device);
        let stopping = self.stopping.contains(&key);
        let opening = self
            .opening
            .as_ref()
            .is_some_and(|opening| DeviceKey::of(&opening.device) == key);
        let open_here = self.is_open_here(&key);
        let mut meta = format!(" · {}", device.version);
        if device.physical {
            meta.push_str(&format!(" · {}", strings.physical));
        }
        meta.push_str(&format!(
            " · {}",
            match (open_here, device.booted) {
                (true, _) => strings.open_here,
                (false, true) => strings.running,
                (false, false) => strings.stopped,
            }
        ));
        let id = format!("{}-{}", device.host_id, device.id);
        let (stop_device, open_device) = (device.clone(), device.clone());
        h_flex()
            .gap_3()
            .px_3()
            .py_3()
            .items_center()
            .child(
                div()
                    .flex()
                    .flex_none()
                    .items_center()
                    .justify_center()
                    .size_8()
                    .rounded(theme.radius)
                    .border_1()
                    .border_color(theme.border.opacity(0.6))
                    .child(Icon::new(Lucide::Smartphone).size_4()),
            )
            .child(
                v_flex()
                    .flex_1()
                    .min_w_0()
                    .child(
                        div()
                            .truncate()
                            .text_sm()
                            .font_medium()
                            .text_color(theme.foreground)
                            .child(device.name.clone()),
                    )
                    .child(
                        h_flex()
                            .min_w_0()
                            .text_xs()
                            .text_color(theme.muted_foreground)
                            .child(div().truncate().child(self.host_label(&device.host_id, cx)))
                            .child(div().flex_none().whitespace_nowrap().child(meta)),
                    ),
            )
            .when(device.booted && !device.physical, |this| {
                this.child(
                    Button::new(ElementId::Name(format!("stop-{id}").into()))
                        .outline()
                        .small()
                        .when(stopping, |button| button.loading(true))
                        .when(!stopping, |button| {
                            button.icon(Icon::new(Lucide::Square).size_3p5())
                        })
                        .tooltip(strings.stop)
                        .disabled(stopping || opening)
                        .on_click(cx.listener(move |this, _, _, cx| {
                            this.stop(vec![stop_device.clone()], cx)
                        })),
                )
            })
            .child(
                Button::new(ElementId::Name(format!("open-{id}").into()))
                    .outline()
                    .small()
                    .map(|button| match (opening, device.booted || open_here) {
                        (true, _) => button.loading(true),
                        (false, true) => button.icon(Icon::new(Lucide::ArrowUpRight)),
                        (false, false) => button.icon(Icon::new(Lucide::Play)),
                    })
                    .label(match (open_here, device.booted) {
                        (true, _) => strings.show,
                        (false, true) => strings.open,
                        (false, false) => strings.start,
                    })
                    .disabled(self.opening.is_some() || stopping)
                    .on_click(
                        cx.listener(move |this, _, _, cx| this.open(open_device.clone(), cx)),
                    ),
            )
            .into_any_element()
    }

    fn render_loading(&self, opening: Option<&Opening>, cx: &App) -> AnyElement {
        let strings = t(cx).devices;
        let theme = cx.theme();
        let opening = opening.map(|opening| &opening.device);
        let name: SharedString = opening.map_or(strings.menu.into(), |d| d.name.clone().into());
        let description = opening.map(|device| {
            format!(
                "{} · {}",
                self.host_label(&device.host_id, cx),
                device.version
            )
        });
        let message = match opening {
            Some(device) if device.booted => strings.opening,
            Some(_) => strings.starting,
            None if self.state.host_status == HostStatus::Installing => self
                .state
                .host_status_detail
                .as_deref()
                .unwrap_or(strings.installing_support),
            None => strings.finding,
        };
        let message = message.to_owned();
        div()
            .size_full()
            .flex()
            .items_center()
            .justify_center()
            .px_6()
            .py_10()
            .child(
                v_flex()
                    .max_w(px(384.))
                    .items_center()
                    .gap_3()
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .justify_center()
                            .size_12()
                            .rounded(px(look::RADIUS_XL))
                            .border_1()
                            .border_color(theme.border)
                            .bg(theme.muted.opacity(0.3))
                            .child(
                                Icon::new(Lucide::Smartphone)
                                    .size_6()
                                    .text_color(theme.muted_foreground),
                            ),
                    )
                    .child(
                        v_flex()
                            .items_center()
                            .gap_1()
                            .child(div().text_sm().font_medium().child(name))
                            .when_some(description, |this, description| {
                                this.child(
                                    div()
                                        .text_xs()
                                        .text_color(theme.muted_foreground)
                                        .child(description),
                                )
                            }),
                    )
                    .child(
                        h_flex()
                            .gap_2()
                            .items_center()
                            .text_xs()
                            .text_color(theme.muted_foreground)
                            .child(look::Spinner::new().xsmall())
                            .child(message),
                    )
                    .child(
                        h_flex()
                            .w_24()
                            .gap_1()
                            .child(
                                div()
                                    .h_1()
                                    .flex_1()
                                    .rounded_full()
                                    .bg(theme.foreground.opacity(0.6)),
                            )
                            .child(div().h_1().flex_1().rounded_full().bg(theme.muted)),
                    ),
            )
            .into_any_element()
    }
}

impl Render for DeviceList {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let strings = t(cx).devices;
        if self.loaded && devices::needs_setup(&self.state) {
            let theme = cx.theme();
            let set_up = self.set_up.clone();
            return div()
                .size_full()
                .child(
                    look::empty_state(Lucide::Smartphone, strings.needs_setup, None, cx).child(
                        Button::new("device-set-up")
                            .outline()
                            .small()
                            .mt_2()
                            .label(strings.needs_setup_hint)
                            .on_click(move |_, window, cx| set_up(window, cx)),
                    ),
                )
                .bg(theme.background)
                .into_any_element();
        }
        let readiness = devices::readiness(&self.state);
        let thread = self.thread.clone();
        let opening = self
            .opening
            .as_ref()
            .filter(|opening| Some(&opening.thread) == thread.as_ref());

        let mut top: Vec<AnyElement> = Vec::new();
        for diagnostic in devices::diagnostics(&self.state) {
            let names: Vec<&str> = diagnostic.incomplete.iter().map(|p| p.name()).collect();
            let cause = format!("{names:?}\u{0}{}", diagnostic.detail);
            if self.dismissed.get(&diagnostic.host_id) == Some(&cause) {
                continue;
            }
            top.push(self.render_diagnostic(&diagnostic, cx));
        }
        // What comes and goes lies over the top of the list, so the list
        // stays where it is: the devices starting, and why an open or a stop
        // failed.
        let mut notes: Vec<Banner> = Vec::new();
        let booting: Vec<&str> = self
            .state
            .booting_devices
            .iter()
            .filter(|device| Some(&device.thread_id) == thread.as_ref())
            .map(|device| device.name.as_str())
            .collect();
        let booting = booting.join(", ");
        if !booting.is_empty() && self.booting_hidden.as_ref() != Some(&booting) {
            notes.push(
                Banner::new(
                    "devices-starting",
                    Tone::Info,
                    (strings.starting_named)(&booting),
                )
                .icon(Lucide::LoaderCircle)
                .on_dismiss(
                    t(cx).dismiss,
                    cx.listener(move |this, _, _, cx| {
                        this.booting_hidden = Some(booting.clone());
                        cx.notify();
                    }),
                ),
            );
        }
        if let Some((_, error)) = self
            .error
            .as_ref()
            .filter(|(failed, _)| Some(failed) == thread.as_ref())
        {
            notes.push(self.render_notice(
                "dismiss-open-error",
                error.clone(),
                |this| this.error = None,
                cx,
            ));
        }
        if let Some(error) = self.stop_error.clone() {
            notes.push(self.render_notice(
                "dismiss-stop-error",
                error,
                |this| this.stop_error = None,
                cx,
            ));
        }

        let body = match body(self.loaded, opening.is_some(), readiness.busy) {
            Body::FirstRead => list_skeleton(strings.finding, cx).into_any_element(),
            Body::Action => self.render_loading(opening, cx),
            Body::List => self.render_list(readiness.ready, cx),
        };
        let theme = cx.theme();
        v_flex()
            .size_full()
            .bg(theme.background)
            .children((!top.is_empty()).then(|| v_flex().flex_none().children(top)))
            .child(
                div()
                    .relative()
                    .flex_1()
                    .min_h_0()
                    .child(body)
                    .children((!notes.is_empty()).then(|| banner::layer().children(notes))),
            )
            .into_any_element()
    }
}

fn list_skeleton(label: &'static str, cx: &App) -> Stateful<Div> {
    let border = cx.theme().border;
    v_flex()
        .id("devices-loading")
        .role(Role::ProgressIndicator)
        .aria_label(label)
        .size_full()
        .px_5()
        .py_8()
        .child(
            v_flex()
                .w_full()
                .max_w(px(576.))
                .mx_auto()
                .gap_3()
                .child(
                    h_flex()
                        .gap_2()
                        .child(look::skeleton(SkeletonShape::Line, cx).size_4().flex_none())
                        .child(look::skeleton(SkeletonShape::Line, cx).h_3().w_24()),
                )
                .child(
                    v_flex()
                        .rounded(px(look::RADIUS_XL))
                        .border_1()
                        .border_color(border.opacity(0.7))
                        .children([0.65, 0.5, 0.57].into_iter().enumerate().map(
                            |(index, width)| {
                                h_flex()
                                    .gap_3()
                                    .px_3()
                                    .py_3()
                                    .when(index > 0, |this| {
                                        this.border_t_1().border_color(border.opacity(0.6))
                                    })
                                    .child(
                                        look::skeleton(SkeletonShape::Card, cx)
                                            .size_8()
                                            .flex_none(),
                                    )
                                    .child(
                                        v_flex()
                                            .flex_1()
                                            .min_w_0()
                                            .gap_1p5()
                                            .child(
                                                look::skeleton(SkeletonShape::Line, cx)
                                                    .w(relative(width))
                                                    .h_3(),
                                            )
                                            .child(
                                                look::skeleton(SkeletonShape::Line, cx)
                                                    .w(relative(0.38))
                                                    .h_2(),
                                            ),
                                    )
                                    .child(
                                        look::skeleton(SkeletonShape::Line, cx)
                                            .h_6()
                                            .w(px(56.))
                                            .flex_none(),
                                    )
                            },
                        )),
                ),
        )
}

impl DeviceList {
    fn render_list(&self, ready: bool, cx: &mut Context<Self>) -> AnyElement {
        let strings = t(cx).devices;
        let groups = devices::groups(&self.state);
        let stoppable: Vec<DeviceSummary> = devices::stoppable(&self.state)
            .into_iter()
            .cloned()
            .collect();
        let all_stopping = stoppable
            .iter()
            .all(|device| self.stopping.contains(&DeviceKey::of(device)));
        let empty = groups.is_empty();
        let sections: Vec<AnyElement> = if ready {
            groups
                .iter()
                .map(|group| {
                    let title = match (group.platform, group.physical) {
                        (DevicePlatform::Ios, true) => strings.ios_devices,
                        (DevicePlatform::Ios, false) => strings.ios_simulators,
                        (DevicePlatform::Android, true) => strings.android_devices,
                        (DevicePlatform::Android, false) => strings.android_emulators,
                    };
                    let rows: Vec<AnyElement> = group
                        .devices
                        .iter()
                        .map(|device| self.render_row(device, cx))
                        .collect();
                    let theme = cx.theme();
                    v_flex()
                        .gap_3()
                        .child(
                            h_flex()
                                .gap_2()
                                .items_center()
                                .text_sm()
                                .text_color(theme.muted_foreground)
                                .child(Icon::new(Lucide::Smartphone).size_4().flex_none())
                                .child(div().font_medium().child(title)),
                        )
                        .child(
                            v_flex()
                                .overflow_hidden()
                                .rounded(px(look::RADIUS_XL))
                                .border_1()
                                .border_color(theme.border.opacity(0.7))
                                .bg(theme.background)
                                .children(rows.into_iter().enumerate().map(|(index, row)| {
                                    div()
                                        .when(index > 0, |this| {
                                            this.border_t_1()
                                                .border_color(theme.border.opacity(0.6))
                                        })
                                        .child(row)
                                })),
                        )
                        .into_any_element()
                })
                .collect()
        } else {
            Vec::new()
        };
        let theme = cx.theme();
        let empty_text = match (self.state.host_status, &self.state.host_status_detail) {
            (HostStatus::Failed, Some(detail)) => detail.clone(),
            (HostStatus::Failed, None) => strings.hub_failed.to_owned(),
            _ => strings.none_found.to_owned(),
        };
        let column = v_flex()
            .w_full()
            .max_w(px(576.))
            .mx_auto()
            .gap_6()
            .when(empty, |this| this.my_auto().items_center())
            .when(empty, |this| {
                this.child(
                    Icon::new(Lucide::Smartphone)
                        .size_6()
                        .text_color(theme.muted_foreground.opacity(0.6)),
                )
                .child(
                    div()
                        .max_w(px(384.))
                        .text_center()
                        .whitespace_normal()
                        .child(empty_text),
                )
            })
            .children(sections)
            .when(devices::no_android_devices(&self.state), |this| {
                this.child(
                    div()
                        .max_w(px(384.))
                        .text_xs()
                        .whitespace_normal()
                        .child(strings.no_android_avds),
                )
            })
            .child(
                h_flex()
                    .flex_wrap()
                    .gap_2()
                    .when(empty, |this| this.justify_center())
                    .child(
                        Button::new("refresh-devices")
                            .outline()
                            .small()
                            .icon(IconName::RefreshCw)
                            .label(strings.refresh)
                            .loading(self.refreshing)
                            .on_click(cx.listener(|this, _, _, cx| this.refresh(cx))),
                    )
                    .when(!stoppable.is_empty(), |this| {
                        this.child(
                            Button::new("stop-all-devices")
                                .outline()
                                .small()
                                .label(strings.stop_all)
                                .disabled(all_stopping)
                                .on_click(cx.listener(move |this, _, _, cx| {
                                    let left = stoppable
                                        .iter()
                                        .filter(|d| !this.stopping.contains(&DeviceKey::of(d)))
                                        .cloned()
                                        .collect();
                                    this.stop(left, cx)
                                })),
                        )
                    }),
            );
        div()
            .id("device-list")
            .size_full()
            .flex()
            .flex_col()
            .overflow_y_scroll()
            .px_5()
            .py_8()
            .text_sm()
            .text_color(theme.muted_foreground)
            .child(column)
            .into_any_element()
    }
}

/// A host's name: this machine in the user's language, others as named.
pub fn host_label(state: &DeviceServiceState, host_id: &str, cx: &App) -> String {
    let strings = t(cx).devices;
    match state.host(host_id) {
        Some(host) if host.kind == HostKind::Local => strings.this_machine.to_owned(),
        Some(host) => host.label.clone(),
        None => strings.device_host.to_owned(),
    }
}

/// What the setup says about `platform`.
pub fn platform_text(check: &PlatformCheck, platform: DevicePlatform, s: &DeviceStrings) -> String {
    let name = platform.name();
    match (check, platform) {
        (PlatformCheck::Ready { host: None, .. }, DevicePlatform::Ios) => s.ios_ready.to_owned(),
        (PlatformCheck::Ready { host: None, .. }, DevicePlatform::Android) => {
            s.android_ready.to_owned()
        }
        (
            PlatformCheck::Ready {
                host: Some(host),
                cloud: true,
            },
            DevicePlatform::Ios,
        ) => (s.ios_cloud)(host),
        (
            PlatformCheck::Ready {
                host: Some(host),
                cloud: true,
            },
            DevicePlatform::Android,
        ) => (s.android_cloud)(host),
        (
            PlatformCheck::Ready {
                host: Some(host), ..
            },
            DevicePlatform::Ios,
        ) => (s.ios_ready_on)(host),
        (
            PlatformCheck::Ready {
                host: Some(host), ..
            },
            DevicePlatform::Android,
        ) => (s.android_ready_on)(host),
        (PlatformCheck::AndroidListUncertain, _) => s.android_list_uncertain.to_owned(),
        (PlatformCheck::Unsupported(Some(reason)), _) => reason_text(reason, s),
        (PlatformCheck::Unsupported(None), _) => (s.not_detected)(name),
        (PlatformCheck::DiscoveryProblem, _) => (s.discovery_problem)(name),
        (PlatformCheck::NoSimulator, _) => s.no_simulator.to_owned(),
        (PlatformCheck::NoAndroidDevice, _) => s.no_android_device.to_owned(),
    }
}

/// The server's reason, in the user's language when tern knows it.
fn reason_text(reason: &str, s: &DeviceStrings) -> String {
    match known_reason(reason) {
        Some(KnownReason::NeedsMacos) => s.reason_needs_macos.to_owned(),
        Some(KnownReason::NoXcrun) => s.reason_no_xcrun.to_owned(),
        Some(KnownReason::NoAndroidSdk) => s.reason_no_android_sdk.to_owned(),
        Some(KnownReason::NoPlatformTools(root)) => (s.reason_no_platform_tools)(&root),
        Some(KnownReason::SshUnreachable) => s.reason_ssh_unreachable.to_owned(),
        None => reason.to_owned(),
    }
}

/// Why a call about the device `name` failed, in the user's language.
pub fn error_text(error: &DeviceCallError, name: &str, s: &DeviceStrings) -> String {
    let error = match error {
        DeviceCallError::Device(error) => error,
        DeviceCallError::Other(message) => return message.clone(),
    };
    match error {
        DeviceError::DeviceBootError {
            reason,
            diagnostics,
            ..
        } => {
            let explanation = match reason {
                BootFailure::DiskSpace => s.boot_disk_space,
                BootFailure::Timeout => s.boot_timeout,
                BootFailure::LaunchFailed => s.boot_launch_failed,
            };
            let summary = format!("{} {explanation}", (s.boot_failed)(name));
            match diagnostics {
                Some(diagnostics) => format!("{summary}\n\n{diagnostics}"),
                None => format!("{summary} {}", s.boot_no_details),
            }
        }
        DeviceError::DeviceNotFoundError { .. } => s.not_found.to_owned(),
        DeviceError::DeviceHostUnavailableError {
            host_id,
            host_label,
            reason,
        } => (s.host_unavailable)(
            host_label.as_deref().unwrap_or(host_id),
            &reason_text(reason, s),
        ),
        DeviceError::DevicePlatformUnavailableError { platform, reason } => {
            (s.platform_unavailable)(platform.name(), &reason_text(reason, s))
        }
        DeviceError::DeviceActionUnavailableError {
            reason: ActionUnavailable::HelperMissing,
            ..
        } => s.helper_missing.to_owned(),
        DeviceError::DeviceActionUnavailableError { platform, .. } => {
            (s.unsupported)(platform.name())
        }
        DeviceError::DeviceOperationError { reason, .. } => match reason {
            OperationFailure::RequestFailed => s.request_failed,
            OperationFailure::CommandFailed => s.command_failed,
            OperationFailure::HubRejected => s.hub_rejected,
            OperationFailure::PackageManagerMissing => s.npm_missing,
            _ => s.operation_failed,
        }
        .to_owned(),
    }
}

#[cfg(test)]
mod tests {
    use std::cell::Cell;
    use std::rc::Rc;

    use gpui_kit::TestAppContext;
    use gpui_kit::test::TestWindowExt as _;
    use tern_protocol::device::DeviceServiceState;

    use super::{Body, DeviceList, body};

    #[gpui_kit::test]
    fn the_setup_button_opens_the_setup_with_nothing_focused(cx: &mut TestAppContext) {
        cx.update(gpui_kit::init);
        let opened = Rc::new(Cell::new(0));
        let count = opened.clone();
        let (_, cx) = cx.add_window_view(|_, cx| {
            let mut list = DeviceList::new(Rc::new(move |_, _| count.set(count.get() + 1)));
            // A server that has yet to set up its devices.
            list.set(None, Some(&DeviceServiceState::default()), None, cx);
            list
        });
        let button = cx.update(|window, cx| {
            window.draw(cx).clear(cx);
            assert!(window.focused(cx).is_none());
            window.find("device-set-up").bounds().center()
        });
        cx.simulate_click(button, Default::default());
        assert_eq!(opened.get(), 1);
    }

    #[test]
    fn a_snapshot_ends_the_skeleton_even_with_no_devices() {
        assert_eq!(body(false, false, false), Body::FirstRead);
        assert_eq!(body(true, false, false), Body::List);
    }

    #[test]
    fn opening_or_starting_a_hub_keeps_action_progress() {
        assert_eq!(body(true, true, false), Body::Action);
        assert_eq!(body(true, false, true), Body::Action);
    }
}
