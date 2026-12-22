//! The setup before devices run on a server: turn its device hub on, check
//! what each platform needs, and decide whether agents may drive devices.
//!
//! Ported from `upstream/apps/web/src/components/device/DeviceSetup.tsx` and
//! the wizard in `upstream/apps/web/src/components/ui/wizard.tsx`.

use gpui_kit::component::button::{Button, ButtonVariants as _};
use gpui_kit::component::dialog::DialogFooter;
use gpui_kit::component::switch::Switch;
use gpui_kit::component::*;
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;
use tern_devices as devices;
use tern_protocol::device::{
    DeviceConfigureInput, DeviceListInput, DevicePlatform, DeviceServiceState, HostStatus,
};

use crate::device_list::{error_text, host_label, platform_text};
use crate::text::t;
use tern_backend::Backend;
use tern_devices::server::{self as device_server, DeviceCall};
use tern_ui::look::{self, Lucide};

/// The setup finished: devices can open.
pub struct SetupDone;

impl EventEmitter<SetupDone> for DeviceSetup {}

/// The call the setup waits on.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Pending {
    Hub,
    Check,
    Agent,
    Complete,
}

pub const STEPS: usize = 3;

/// The width of the setup, as upstream's wizard (`max-w-xl`).
const SETUP_WIDTH: f32 = 576.;

/// Opens `setup` in a dialog, with its steps' buttons in the footer.
pub fn open_dialog(setup: Entity<DeviceSetup>, window: &mut Window, cx: &mut App) {
    window.open_dialog(cx, move |dialog, _, cx| {
        let t = t(cx);
        let strings = t.devices;
        let footer = setup.read(cx).footer();
        let (back, next) = (setup.clone(), setup.clone());
        let leading = if footer.step == 0 {
            tern_ui::surfaces::dialog_cancel(t.cancel)
        } else {
            Button::new("device-setup-back")
                .outline()
                .label(strings.setup_back)
                .disabled(!footer.back_enabled)
                .on_click(move |_, _, cx| back.update(cx, |setup, cx| setup.back(cx)))
        };
        let last = footer.step + 1 == STEPS;
        let action = Button::new("device-setup-next")
            .primary()
            .label(match (last, footer.saving) {
                (false, _) => strings.setup_continue,
                (true, false) => strings.setup_done,
                (true, true) => strings.saving,
            })
            .disabled(!footer.next_enabled)
            .on_click(move |_, _, cx| next.update(cx, |setup, cx| setup.next(cx)));
        tern_ui::surfaces::dialog(dialog, strings.setup_title, setup.clone(), cx)
            .w(px(SETUP_WIDTH))
            .footer(DialogFooter::new().child(leading).child(action))
    });
}

pub struct DeviceSetup {
    backend: Backend,
    state: DeviceServiceState,
    step: usize,
    pending: Option<Pending>,
    error: Option<SharedString>,
    _task: Option<Task<()>>,
}

impl DeviceSetup {
    pub fn new(backend: Backend, state: DeviceServiceState) -> Self {
        Self {
            backend,
            state,
            step: 0,
            pending: None,
            error: None,
            _task: None,
        }
    }

    pub fn set_state(&mut self, state: DeviceServiceState, cx: &mut Context<Self>) {
        self.state = state;
        cx.notify();
    }

    fn enabled(&self) -> bool {
        self.state.host_status != HostStatus::Disabled
    }

    fn busy(&self) -> bool {
        devices::readiness(&self.state).busy
    }

    /// Lists the devices, as upstream does while the hub is on.
    pub fn probe(&mut self, cx: &mut Context<Self>) {
        if self.enabled() && self.pending.is_none() {
            self.run(
                Pending::Check,
                DeviceCall::List(DeviceListInput::default()),
                cx,
            );
        }
    }

    fn run(&mut self, pending: Pending, call: DeviceCall, cx: &mut Context<Self>) {
        self.pending = Some(pending);
        self.error = None;
        let answer = device_server::call(&self.backend, call);
        self._task = Some(cx.spawn(async move |this, cx| {
            let result = answer.await;
            let _ = this.update(cx, |this, cx| {
                this.pending = None;
                match result {
                    Ok(()) if pending == Pending::Complete => cx.emit(SetupDone),
                    Ok(()) => {}
                    // A check that fails shows in what the hosts report.
                    Err(_) if pending == Pending::Check => {}
                    Err(error) => {
                        this.error = Some(error_text(&error, "", t(cx).devices).into());
                    }
                }
                cx.notify();
            });
        }));
        cx.notify();
    }

    fn configure(&mut self, pending: Pending, input: DeviceConfigureInput, cx: &mut Context<Self>) {
        self.run(pending, DeviceCall::Configure(input), cx);
    }

    /// Whether the footer's buttons can act.
    pub fn footer(&self) -> Footer {
        let ready = devices::readiness(&self.state).ready;
        Footer {
            step: self.step,
            back_enabled: !self.busy() && self.pending.is_none(),
            next_enabled: ready && self.pending.is_none(),
            saving: self.pending == Some(Pending::Complete),
        }
    }

    pub fn back(&mut self, cx: &mut Context<Self>) {
        self.step = self.step.saturating_sub(1);
        cx.notify();
    }

    /// Goes to the next step, or finishes on the last.
    pub fn next(&mut self, cx: &mut Context<Self>) {
        if !self.footer().next_enabled {
            return;
        }
        if self.step + 1 < STEPS {
            self.step += 1;
            cx.notify();
        } else {
            let input = DeviceConfigureInput {
                onboarding_completed: Some(true),
                ..Default::default()
            };
            self.configure(Pending::Complete, input, cx);
        }
    }

    fn go_to(&mut self, step: usize, cx: &mut Context<Self>) {
        if step <= self.step && !self.busy() && self.pending.is_none() {
            self.step = step;
            cx.notify();
        }
    }

    fn render_steps(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let strings = t(cx).devices;
        let names = [
            strings.step_hub,
            strings.step_simulators,
            strings.step_agent,
        ];
        let theme = cx.theme();
        let tray = if theme.is_dark() {
            theme.foreground.opacity(0.04)
        } else {
            theme.background
        };
        h_flex()
            .w_full()
            .gap_1()
            .p_1()
            .rounded(px(look::RADIUS_XL))
            .bg(tray)
            .border_1()
            .border_color(theme.border.opacity(0.6))
            .children(names.into_iter().enumerate().map(|(index, name)| {
                let theme = cx.theme();
                let current = index == self.step;
                let done = index < self.step;
                let mark = div()
                    .flex()
                    .flex_none()
                    .items_center()
                    .justify_center()
                    .size_5()
                    .rounded_full()
                    .border_1()
                    .text_sm()
                    .font_medium()
                    .map(|this| match (done, current) {
                        (true, _) => this
                            .bg(theme.primary)
                            .border_color(theme.primary)
                            .text_color(theme.primary_foreground)
                            .child(Icon::new(Lucide::Check).size_3p5()),
                        (false, true) => this
                            .bg(theme.primary.opacity(0.1))
                            .border_color(theme.primary.opacity(0.3))
                            .text_color(theme.primary)
                            .child((index + 1).to_string()),
                        (false, false) => this
                            .bg(theme.popover)
                            .border_color(theme.border)
                            .text_color(theme.muted_foreground)
                            .child((index + 1).to_string()),
                    });
                h_flex()
                    .id(("setup-step", index))
                    .flex_1()
                    .min_w_0()
                    .gap_2()
                    .items_center()
                    .px(px(10.))
                    .py_2()
                    .rounded(px(look::RADIUS_LG))
                    .when(current, |this| {
                        this.bg(theme.popover)
                            .border_1()
                            .border_color(theme.border.opacity(0.6))
                            .shadow_xs()
                    })
                    .when(!current && index < self.step, |this| {
                        this.cursor_pointer().hover(|this| this.bg(theme.popover))
                    })
                    .on_click(cx.listener(move |this, _, _, cx| this.go_to(index, cx)))
                    .child(mark)
                    .child(
                        div()
                            .min_w_0()
                            .truncate()
                            .text_sm()
                            .font_medium()
                            .text_color(if current {
                                theme.foreground
                            } else {
                                theme.muted_foreground
                            })
                            .child(name),
                    )
            }))
    }

    fn status_line(&self, spinning: bool, text: &'static str, cx: &App) -> AnyElement {
        let theme = cx.theme();
        h_flex()
            .gap_2()
            .items_center()
            .text_xs()
            .text_color(theme.muted_foreground)
            .child(if spinning {
                look::Spinner::new().xsmall().into_any_element()
            } else {
                Icon::new(Lucide::Check)
                    .size_3()
                    .text_color(theme.success)
                    .into_any_element()
            })
            .child(text)
            .into_any_element()
    }

    fn hub_status(&self, cx: &App) -> Option<AnyElement> {
        let strings = t(cx).devices;
        let pending = self.pending == Some(Pending::Hub)
            || (self.busy() && self.pending != Some(Pending::Agent));
        if pending {
            let text = match self.state.host_status {
                HostStatus::Installing => strings.installing_hub,
                HostStatus::Starting => strings.starting_hub,
                _ => strings.updating_hub,
            };
            return Some(self.status_line(true, text, cx));
        }
        devices::readiness(&self.state)
            .ready
            .then(|| self.status_line(false, strings.hub_ready, cx))
    }

    fn agent_status(&self, cx: &App) -> Option<AnyElement> {
        let strings = t(cx).devices;
        if self.pending == Some(Pending::Agent) {
            let text = match self.state.host_status {
                HostStatus::Installing => strings.installing_agent,
                HostStatus::Starting => strings.starting_agent,
                _ => strings.updating_agent,
            };
            return Some(self.status_line(true, text, cx));
        }
        devices::agent_tools_ready(&self.state)
            .then(|| self.status_line(false, strings.agent_ready, cx))
    }

    fn section(title: &'static str) -> Div {
        v_flex()
            .gap_3()
            .text_sm()
            .child(div().font_medium().child(title))
    }

    fn switch_row(description: &'static str, switch: Switch, cx: &App) -> impl IntoElement {
        h_flex()
            .w_full()
            .items_start()
            .justify_between()
            .gap_4()
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .whitespace_normal()
                    .text_color(cx.theme().muted_foreground)
                    .child(description),
            )
            .child(switch)
    }

    fn render_platforms(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let strings = t(cx).devices;
        let disabled = !self.enabled() || self.busy() || self.pending.is_some();
        let checking = self.pending == Some(Pending::Check);
        let platforms = [DevicePlatform::Ios, DevicePlatform::Android].map(|platform| {
            let check = devices::platform_check(&self.state, platform);
            let text = platform_text(&check, platform, strings);
            let theme = cx.theme();
            h_flex()
                .items_start()
                .gap_2()
                .px_3()
                .py_2()
                .rounded(theme.radius)
                .border_1()
                .border_color(theme.border.opacity(0.6))
                .child(
                    Icon::new(if check.ready() {
                        Lucide::Check
                    } else {
                        Lucide::CircleAlert
                    })
                    .size_4()
                    .flex_none()
                    .mt(px(2.))
                    .text_color(if check.ready() {
                        theme.success
                    } else {
                        theme.muted_foreground
                    }),
                )
                .child(
                    v_flex()
                        .min_w_0()
                        .child(div().font_medium().child(platform.name()))
                        .child(
                            div()
                                .text_xs()
                                .whitespace_normal()
                                .text_color(theme.muted_foreground)
                                .child(text),
                        ),
                )
        });
        let theme = cx.theme();
        let diagnostics: Vec<String> = devices::diagnostics(&self.state)
            .into_iter()
            .map(|d| format!("{}: {}", host_label(&self.state, &d.host_id, cx), d.detail))
            .collect();
        Self::section(strings.check_support)
            .children(platforms)
            .when(!diagnostics.is_empty(), |this| {
                this.child(
                    v_flex()
                        .gap_1()
                        .text_xs()
                        .text_color(theme.muted_foreground)
                        .children(
                            diagnostics
                                .into_iter()
                                .map(|line| div().whitespace_normal().child(line)),
                        ),
                )
            })
            .child(
                div()
                    .text_xs()
                    .whitespace_normal()
                    .text_color(theme.muted_foreground)
                    .child(strings.either_platform),
            )
            .child(
                h_flex().child(
                    Button::new("device-check-again")
                        .outline()
                        .small()
                        .loading(checking)
                        .label(if checking {
                            strings.checking
                        } else {
                            strings.check_again
                        })
                        .disabled(disabled)
                        .on_click(cx.listener(|this, _, _, cx| {
                            this.run(
                                Pending::Check,
                                DeviceCall::List(DeviceListInput::default()),
                                cx,
                            )
                        })),
                ),
            )
    }
}

/// What the dialog's footer shows.
pub struct Footer {
    pub step: usize,
    pub back_enabled: bool,
    pub next_enabled: bool,
    pub saving: bool,
}

impl Render for DeviceSetup {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let strings = t(cx).devices;
        let enabled = self.enabled();
        let locked = self.busy() || self.pending.is_some();
        let mut body = v_flex().w_full().gap_4();
        if self.step == 0 {
            let hub = Switch::new("device-hub")
                .checked(enabled)
                .disabled(locked)
                .on_click(cx.listener(|this, on: &bool, _, cx| {
                    let input = DeviceConfigureInput {
                        enabled: Some(*on),
                        agent_access_enabled: (!*on).then_some(false),
                        ..Default::default()
                    };
                    this.configure(Pending::Hub, input, cx);
                }));
            body = body.child(
                Self::section(strings.enable_hub)
                    .child(Self::switch_row(strings.hub_description, hub, cx))
                    .children(self.hub_status(cx)),
            );
            if enabled && devices::local_platforms_unavailable(&self.state) {
                body = body.child(self.render_platforms(cx));
            }
        } else if self.step == 1 {
            body = body.child(self.render_platforms(cx));
        } else {
            let agents = Switch::new("device-agents")
                .checked(self.state.agent_access_enabled)
                .disabled(!enabled || locked)
                .on_click(cx.listener(|this, on: &bool, _, cx| {
                    let input = DeviceConfigureInput {
                        agent_access_enabled: Some(*on),
                        ..Default::default()
                    };
                    this.configure(Pending::Agent, input, cx);
                }));
            let theme = cx.theme();
            body = body.child(
                Self::section(strings.allow_agents)
                    .child(Self::switch_row(strings.agent_description, agents, cx))
                    .children(self.agent_status(cx))
                    .child(
                        div()
                            .text_xs()
                            .whitespace_normal()
                            .text_color(theme.muted_foreground)
                            .child(strings.agent_off_note),
                    ),
            );
        }
        let theme = cx.theme();
        let failure = self.error.clone().or_else(|| {
            (self.state.host_status == HostStatus::Failed)
                .then(|| self.state.host_status_detail.clone().map(Into::into))
                .flatten()
        });
        v_flex()
            .w_full()
            .gap_4()
            .child(
                div()
                    .text_sm()
                    .whitespace_normal()
                    .text_color(theme.muted_foreground)
                    .child(strings.setup_description),
            )
            .child(self.render_steps(cx))
            .child(body)
            .when_some(failure, |this, failure| {
                let theme = cx.theme();
                this.child(
                    div()
                        .text_xs()
                        .whitespace_normal()
                        .text_color(theme.danger)
                        .child(failure),
                )
            })
    }
}
