use std::time::Duration;

use sysinfo::{Pid, ProcessRefreshKind, ProcessesToUpdate, System};
use tern_backend::Session;
use tern_core::RpcError;
use tern_protocol::performance::{Mode, SUBSCRIBE, Sample};
use tern_protocol::thread_resources::Usage;
use tern_thread_panel::resources::{cpu, memory};

use super::*;

#[derive(Default)]
pub(super) struct Performance {
    pub(super) target: Option<Session>,
    pub(super) server_name: Option<String>,
    local_task: Option<Task<()>>,
    remote_task: Option<Task<()>>,
    local: Option<Usage>,
    remote: Option<Sample>,
    unavailable: Option<bool>,
}

impl SettingsPage {
    pub(crate) fn set_performance_server(
        &mut self,
        target: Option<Session>,
        name: Option<String>,
        cx: &mut Context<Self>,
    ) {
        let state = &mut self.performance;
        let changed = match (&state.target, &target) {
            (None, None) => false,
            (Some(old), Some(next)) => !old.same_connection(next),
            _ => true,
        };
        if changed {
            state.target = target;
            state.stop_remote();
        }
        if changed || state.server_name != name {
            state.server_name = name;
            cx.notify();
        }
    }

    pub(super) fn follow_performance(&mut self, visible: bool, cx: &mut Context<Self>) {
        let state = &mut self.performance;
        if !visible {
            state.stop_remote();
            state.local_task = None;
            state.local = None;
            return;
        }
        if state.local_task.is_none() {
            state.local_task = Some(cx.spawn(async |page, cx| {
                let mut system = None;
                loop {
                    let (next, sample) = cx
                        .background_executor()
                        .spawn(async move { sample_local(system) })
                        .await;
                    system = next;
                    if page
                        .update(cx, |page, cx| {
                            page.performance.local = sample;
                            cx.notify();
                        })
                        .is_err()
                    {
                        break;
                    }
                    cx.background_executor().timer(Duration::from_secs(2)).await;
                }
            }));
        }
        if state.remote_task.is_none()
            && let Some(session) = state.target.clone()
        {
            state.remote_task = Some(cx.spawn(async move |page, cx| {
                let mut samples = session.latest_result::<_, Sample>(SUBSCRIBE, Mode::Usage);
                let mut unsupported = false;
                while samples.changed().await.is_ok() {
                    let sample = samples.borrow_and_update().clone();
                    match sample {
                        Some(Ok(sample)) => {
                            if page
                                .update(cx, |page, cx| {
                                    page.performance.remote = Some(sample);
                                    cx.notify();
                                })
                                .is_err()
                            {
                                return;
                            }
                        }
                        Some(Err(error)) => {
                            unsupported = unknown_method(&error);
                            break;
                        }
                        None => {}
                    }
                }
                let _ = page.update(cx, |page, cx| {
                    page.performance.remote = None;
                    page.performance.unavailable = session.is_connected().then_some(unsupported);
                    cx.notify();
                });
            }));
        }
    }
}

impl Performance {
    fn stop_remote(&mut self) {
        self.remote_task = None;
        self.remote = None;
        self.unavailable = None;
    }

    pub(super) fn render(&self, cx: &App) -> AnyElement {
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
            .child(usage_row("tern", self.local, cx));
        if let Some(sample) = &self.remote {
            content = content
                .child(usage_row("tern-server", sample.server, cx))
                .children(sample.agents.iter().map(|agent| {
                    let label = format!(
                        "{} ({})",
                        words.performance_agents,
                        provider(&agent.provider)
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
            None if self.target.is_none() => Some(words.performance_disconnected),
            None => None,
        };
        content
            .children(status.map(|text| div().text_sm().text_color(muted).child(text)))
            .into_any_element()
    }
}

pub(crate) fn provider(driver: &str) -> &str {
    match driver {
        "claudeAgent" => "Claude",
        "codex" => "Codex",
        "antigravity" => "Antigravity",
        other => other,
    }
}

fn unknown_method(error: &RpcError) -> bool {
    let RpcError::Defect(detail) = error else {
        return false;
    };
    let Some(message) = detail.as_str().or_else(|| detail["message"].as_str()) else {
        return false;
    };
    message.strip_prefix("Unknown request tag: ") == Some(SUBSCRIBE)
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

fn sample_local(mut system: Option<System>) -> (Option<System>, Option<Usage>) {
    let baseline = system.is_some();
    if system.is_none() {
        system = System::new().ok();
    }
    let usage = system.as_mut().and_then(|system| {
        let pid = Pid::from_u32(std::process::id());
        system.refresh_processes_specifics(
            ProcessesToUpdate::Some(&[pid]),
            true,
            ProcessRefreshKind::nothing()
                .with_cpu()
                .with_memory()
                .without_tasks(),
        );
        let process = system.process(pid)?;
        let cpu = process.cpu_usage();
        Some(Usage {
            resident_bytes: process.memory(),
            cpu_percent: (baseline && cpu.is_finite()).then_some(cpu),
        })
    });
    (system, usage)
}

#[cfg(test)]
mod tests {
    use super::{SUBSCRIBE, unknown_method};
    use serde_json::json;
    use tern_core::RpcError;

    #[test]
    fn only_the_unknown_method_defect_means_the_server_is_old() {
        assert!(unknown_method(&RpcError::Defect(json!(format!(
            "Unknown request tag: {SUBSCRIBE}"
        )))));
        assert!(!unknown_method(&RpcError::Defect(json!(
            "Invalid performance subscription mode"
        ))));
        assert!(!unknown_method(&RpcError::Interrupted));
    }
}
