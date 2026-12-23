//! The Performance settings section: how much memory and CPU tern, the server
//! on screen, its agents and its terminals use, read again while it shows.

use std::time::Duration;

use gpui_kit::component::*;
use gpui_kit::*;
use tern_backend::Session;
use tern_protocol::performance::{Mode, SUBSCRIBE, Sample};
use tern_protocol::thread_resources::Usage;
use tern_thread_panel::performance::{OwnProcess, agent_name, too_old};
use tern_thread_panel::resources::{cpu, memory};

use crate::text::t;

/// How often the section reads what tern itself uses.
const READ_AGAIN: Duration = Duration::from_secs(2);

/// The section. It reads only while it shows ([`Self::follow`]).
#[derive(Default)]
pub struct PerformanceView {
    /// The connection to the server on screen, whose readings show.
    server: Option<Session>,
    server_name: Option<String>,
    own_task: Option<Task<()>>,
    server_task: Option<Task<()>>,
    /// What tern itself uses.
    own: Option<Usage>,
    /// What the server, its agents and its terminals use.
    sample: Option<Sample>,
    /// The server stopped its readings: `true` when it is too old to have
    /// any.
    unavailable: Option<bool>,
}

impl PerformanceView {
    /// Shows the server behind `server`, called `name`.
    pub fn set_server(
        &mut self,
        server: Option<Session>,
        name: Option<String>,
        cx: &mut Context<Self>,
    ) {
        let changed = match (&self.server, &server) {
            (None, None) => false,
            (Some(old), Some(next)) => !old.same_connection(next),
            _ => true,
        };
        if changed {
            self.server = server;
            self.stop_server();
        }
        if changed || self.server_name != name {
            self.server_name = name;
            cx.notify();
        }
    }

    /// Reads while `visible`, and forgets the readings when not.
    pub fn follow(&mut self, visible: bool, cx: &mut Context<Self>) {
        if !visible {
            self.stop_server();
            self.own_task = None;
            self.own = None;
            return;
        }
        if self.own_task.is_none() {
            self.own_task = Some(cx.spawn(async |view, cx| {
                let mut process = OwnProcess::default();
                loop {
                    let (next, usage) = cx
                        .background_executor()
                        .spawn(async move {
                            let usage = process.read();
                            (process, usage)
                        })
                        .await;
                    process = next;
                    if view
                        .update(cx, |view, cx| {
                            view.own = usage;
                            cx.notify();
                        })
                        .is_err()
                    {
                        break;
                    }
                    cx.background_executor().timer(READ_AGAIN).await;
                }
            }));
        }
        if self.server_task.is_none()
            && let Some(session) = self.server.clone()
        {
            self.server_task = Some(cx.spawn(async move |view, cx| {
                let mut samples = session.latest_result::<_, Sample>(SUBSCRIBE, Mode::Usage);
                let mut unsupported = false;
                while samples.changed().await.is_ok() {
                    let sample = samples.borrow_and_update().clone();
                    match sample {
                        Some(Ok(sample)) => {
                            if view
                                .update(cx, |view, cx| {
                                    view.sample = Some(sample);
                                    cx.notify();
                                })
                                .is_err()
                            {
                                return;
                            }
                        }
                        Some(Err(error)) => {
                            unsupported = too_old(&error);
                            break;
                        }
                        None => {}
                    }
                }
                let _ = view.update(cx, |view, cx| {
                    view.sample = None;
                    view.unavailable = session.is_connected().then_some(unsupported);
                    cx.notify();
                });
            }));
        }
    }

    fn stop_server(&mut self) {
        self.server_task = None;
        self.sample = None;
        self.unavailable = None;
    }
}

impl Render for PerformanceView {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let words = t(cx);
        let muted = cx.theme().muted_foreground;
        let mut content = v_flex()
            .w_full()
            .gap_2()
            .child(table_row(
                "",
                words.performance_memory.into(),
                words.performance_cpu.into(),
                cx,
            ))
            .child(usage_row("tern", self.own, cx));
        if let Some(sample) = &self.sample {
            content = content
                .child(usage_row("tern-server", sample.server, cx))
                .children(sample.agents.iter().map(|agent| {
                    let label = format!(
                        "{} ({})",
                        words.performance_agents,
                        agent_name(&agent.provider)
                    );
                    usage_row(label, Some(agent.usage), cx)
                }))
                .child(usage_row(
                    words.performance_terminals,
                    Some(sample.terminals),
                    cx,
                ))
                .child(table_row(
                    words.performance_machine,
                    format!(
                        "{} / {}",
                        memory(sample.memory_used),
                        memory(sample.memory_total)
                    ),
                    sample.cpu_percent.map(cpu).unwrap_or_else(unavailable),
                    cx,
                ));
            if !sample.pressure_supported {
                content = content.child(
                    div()
                        .text_sm()
                        .text_color(muted)
                        .child(words.performance_no_pressure),
                );
            }
        }
        if let Some(name) = &self.server_name {
            content = content.child(
                h_flex()
                    .gap_2()
                    .text_sm()
                    .text_color(muted)
                    .child(words.performance_server)
                    .child(div().font_medium().child(name.clone())),
            );
        }
        let status = match self.unavailable {
            Some(true) => Some(words.performance_old),
            Some(false) => Some(words.performance_unavailable),
            None if self.server.is_none() => Some(words.performance_disconnected),
            None => None,
        };
        content.children(status.map(|text| div().text_sm().text_color(muted).child(text)))
    }
}

fn unavailable() -> String {
    "—".into()
}

fn usage_row(label: impl Into<SharedString>, usage: Option<Usage>, cx: &App) -> Div {
    table_row(
        label,
        usage
            .map(|usage| memory(usage.resident_bytes))
            .unwrap_or_else(unavailable),
        usage
            .and_then(|usage| usage.cpu_percent)
            .map(cpu)
            .unwrap_or_else(unavailable),
        cx,
    )
}

fn table_row(label: impl Into<SharedString>, ram: String, cpu: String, cx: &App) -> Div {
    let theme = cx.theme();
    h_flex()
        .w_full()
        .gap_3()
        .px_3()
        .py_2()
        .border_b_1()
        .border_color(theme.border)
        .text_sm()
        .child(div().min_w_0().flex_1().child(label.into()))
        .child(div().min_w(px(115.)).text_right().child(ram))
        .child(div().min_w(px(50.)).text_right().child(cpu))
}
