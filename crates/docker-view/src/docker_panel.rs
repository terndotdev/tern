//! The containers of the Docker engine on this Mac, in a tab of the panel
//! beside the conversation: grouped by compose project with the thread's
//! own first, with their state, uptime and ports, actions on a container or
//! a project, and the selected container's log as it streams.
//!
//! The tab runs the `docker` CLI through [`tern_docker::cli`], so it shows what
//! the agents' own `docker` commands see.

use std::collections::HashSet;
use std::time::Duration;

use gpui_kit::component::button::{Button, ButtonVariant, ButtonVariants as _};
use gpui_kit::component::menu::{ContextMenuExt as _, PopupMenuItem};
use gpui_kit::component::*;
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;
use jiff::Timestamp;
use tern_docker::{
    self as docker, ComposeAction, Container, ContainerAction, Group, LogBuffer, Port, Project,
    Status,
};

use tern_core::tone::Tone;
use tern_docker::cli::{Docker, Event, Events, Status as CliStatus, Target};
use tern_l10n::by_platform;

use crate::prefs;
use crate::text::{Text, t};
use tern_ui::banner::{self, Banner, Tone as BannerTone};
use tern_ui::live_tooltip::LiveTooltip as _;
use tern_ui::look::{self, Spinner};

/// Where Docker's own page says how to install Docker Desktop on this system.
const INSTALL_URL: &str = by_platform(
    "https://docs.docker.com/desktop/setup/install/mac-install/",
    "https://docs.docker.com/desktop/setup/install/windows-install/",
    "https://docs.docker.com/desktop/setup/install/linux/",
);
/// How often uptimes are drawn again.
const CLOCK: Duration = Duration::from_secs(30);

pub struct DockerPanel {
    docker: Docker,
    _follow: Task<()>,
    /// The CLI path the runtime was started with, to restart it when the
    /// setting changes.
    chosen: Option<String>,
    status: CliStatus,
    /// A connection attempt is pending. On retry, keep the last status visible.
    looking: bool,
    containers: Vec<Container>,
    /// The thread's worktree and its project's folder, whose compose
    /// projects come first.
    folders: Vec<String>,
    /// The container whose log shows, by id.
    selected: Option<String>,
    log: LogBuffer,
    /// Whether the log stopped, as its container did.
    log_ended: bool,
    /// The longest line of the log, which sets how wide its list scrolls.
    widest: Option<usize>,
    log_scroll: UniformListScrollHandle,
    /// The containers and projects an action is running on.
    busy: HashSet<Target>,
    /// What the CLI said when an action failed.
    error: Option<SharedString>,
    _clock: Task<()>,
    _prefs: Subscription,
}

impl DockerPanel {
    pub fn new(cx: &mut Context<Self>) -> Self {
        let chosen = prefs::get(cx).docker_cli;
        let runtime = Docker::start(chosen.clone());
        Self::on(chosen, runtime, cx)
    }

    /// The tab on a runtime already started at `chosen`, such as a fake
    /// one.
    pub fn on(
        chosen: Option<String>,
        (docker, events): (Docker, Events),
        cx: &mut Context<Self>,
    ) -> Self {
        let follow = follow(events, cx);
        let clock = cx.spawn(async move |this, cx| {
            loop {
                cx.background_executor().timer(CLOCK).await;
                if this.update(cx, |_, cx| cx.notify()).is_err() {
                    break;
                }
            }
        });
        let prefs = cx.observe_global::<prefs::Prefs>(|this, cx| {
            let chosen = prefs::get(cx).docker_cli;
            if chosen != this.chosen {
                this.restart(chosen, cx);
            }
        });
        Self {
            docker,
            _follow: follow,
            chosen,
            status: CliStatus::Looking,
            looking: true,
            containers: Vec::new(),
            folders: Vec::new(),
            selected: None,
            log: LogBuffer::default(),
            log_ended: false,
            widest: None,
            log_scroll: UniformListScrollHandle::new(),
            busy: HashSet::new(),
            error: None,
            _clock: clock,
            _prefs: prefs,
        }
    }

    /// Starts over with the CLI at `chosen`, or one found automatically.
    fn restart(&mut self, chosen: Option<String>, cx: &mut Context<Self>) {
        // Dropping the old runtime's events stops it and its processes.
        let (docker, events) = Docker::start(chosen.clone());
        self.docker = docker;
        self._follow = follow(events, cx);
        self.chosen = chosen;
        self.status = CliStatus::Looking;
        self.looking = true;
        self.containers.clear();
        self.busy.clear();
        self.error = None;
        if let Some(id) = self.selected.clone() {
            self.show_log(Some(id), cx);
        }
        cx.notify();
    }

    /// Tells the tab the thread's folders: its worktree, then its project's
    /// folder.
    pub fn set_folders(&mut self, folders: Vec<String>, cx: &mut Context<Self>) {
        if folders != self.folders {
            self.folders = folders;
            cx.notify();
        }
    }

    /// The folders it was last told.
    pub fn folders(&self) -> &[String] {
        &self.folders
    }

    fn receive(&mut self, event: Event, cx: &mut Context<Self>) {
        match event {
            Event::Status(CliStatus::Looking) => self.looking = true,
            Event::Status(status) => {
                if !matches!(status, CliStatus::Ready(_)) {
                    self.containers.clear();
                }
                self.status = status;
                self.looking = false;
            }
            Event::Containers(containers) => {
                self.containers = containers;
                let gone = self
                    .selected
                    .as_ref()
                    .is_some_and(|id| !self.containers.iter().any(|c| &c.id == id));
                if gone {
                    self.show_log(None, cx);
                }
            }
            Event::Log(id, bytes) => {
                if self.selected.as_deref() != Some(id.as_str()) {
                    return;
                }
                let following = self.log_scroll.is_scrolled_to_end().unwrap_or(true);
                self.log.push(&bytes);
                self.log_ended = false;
                self.widest = widest_line(&self.log);
                if following {
                    self.log_scroll.scroll_to_bottom();
                }
            }
            Event::LogEnded(id) => {
                if self.selected.as_deref() == Some(id.as_str()) {
                    self.log_ended = true;
                }
            }
            Event::ActionEnded(target, error) => {
                self.busy.remove(&target);
                if let Some(error) = error {
                    self.error = Some(error.into());
                }
            }
        }
        cx.notify();
    }

    /// Shows the log of the container `id`, or of none.
    fn show_log(&mut self, id: Option<String>, cx: &mut Context<Self>) {
        self.selected = id.clone();
        self.log = LogBuffer::default();
        self.log_ended = false;
        self.widest = None;
        self.log_scroll = UniformListScrollHandle::new();
        self.docker.follow_logs(id);
        cx.notify();
    }

    fn select(&mut self, id: &str, cx: &mut Context<Self>) {
        let id = (self.selected.as_deref() != Some(id)).then(|| id.to_owned());
        self.show_log(id, cx);
    }

    fn act(&mut self, action: ContainerAction, id: String, cx: &mut Context<Self>) {
        self.error = None;
        self.busy.insert(Target::Container(id.clone()));
        self.docker.container(action, id);
        cx.notify();
    }

    fn compose(&mut self, action: ComposeAction, project: Project, cx: &mut Context<Self>) {
        self.error = None;
        self.busy.insert(Target::Project(project.name.clone()));
        self.docker.compose(action, project);
        cx.notify();
    }

    /// Asks before removing a container, then removes it.
    fn confirm_remove(
        &mut self,
        container: &Container,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let (panel, id, name) = (
            cx.weak_entity(),
            container.id.clone(),
            container.name.clone(),
        );
        window.open_alert_dialog(cx, move |alert, _, cx| {
            let (panel, id, t) = (panel.clone(), id.clone(), t(cx));
            tern_ui::surfaces::alert(alert, cx)
                .title(t.docker_remove_title)
                .description((t.docker_remove_body)(&name))
                .ok_text(t.remove)
                .cancel_text(t.cancel)
                .ok_variant(ButtonVariant::Danger)
                .show_cancel(true)
                .on_ok(move |_, _, cx| {
                    let _ = panel.update(cx, |panel, cx| {
                        panel.act(ContainerAction::Remove, id.clone(), cx)
                    });
                    true
                })
        });
    }

    /// Asks before taking a compose project down, then takes it down.
    fn confirm_down(&mut self, project: Project, window: &mut Window, cx: &mut Context<Self>) {
        let panel = cx.weak_entity();
        window.open_alert_dialog(cx, move |alert, _, cx| {
            let (panel, project, t) = (panel.clone(), project.clone(), t(cx));
            tern_ui::surfaces::alert(alert, cx)
                .title(t.docker_down_title)
                .description((t.docker_down_body)(&project.name))
                .ok_text(t.docker_take_down)
                .cancel_text(t.cancel)
                .ok_variant(ButtonVariant::Danger)
                .show_cancel(true)
                .on_ok(move |_, _, cx| {
                    let project = project.clone();
                    let _ = panel.update(cx, |panel, cx| {
                        panel.compose(ComposeAction::Down, project, cx)
                    });
                    true
                })
        });
    }

    /// A state with nothing to list, as the shared empty state draws it,
    /// with what the CLI said and what the user can do about it.
    fn render_note(
        &self,
        title: &'static str,
        body: SharedString,
        detail: Option<SharedString>,
        buttons: Vec<AnyElement>,
        cx: &App,
    ) -> AnyElement {
        let theme = cx.theme();
        look::empty_state(look::Lucide::Container, title, Some(body), cx)
            .when_some(detail, |this, detail| {
                this.child(
                    div()
                        .w_full()
                        .max_w(px(420.))
                        .p_2()
                        .rounded(theme.radius_lg)
                        .border_1()
                        .border_color(theme.border)
                        .bg(look::code_surface(cx))
                        .text_xs()
                        .font_family(theme.mono_font_family.clone())
                        .text_color(theme.muted_foreground)
                        .child(detail),
                )
            })
            .when(!buttons.is_empty(), |this| {
                this.child(
                    h_flex()
                        .pt_1()
                        .gap_2()
                        .flex_wrap()
                        .justify_center()
                        .children(buttons),
                )
            })
            .into_any_element()
    }

    fn retry_button(&self, cx: &mut Context<Self>) -> AnyElement {
        Button::new("docker-retry")
            .small()
            .outline()
            .when(!self.looking, |button| button.icon(IconName::RefreshCw))
            .when(self.looking, |button| button.child(Spinner::new().xsmall()))
            .label(t(cx).docker_retry)
            .disabled(self.looking)
            .on_click(cx.listener(|this, _, _, cx| {
                if this.docker.retry() {
                    this.looking = true;
                    cx.notify();
                } else {
                    this.restart(this.chosen.clone(), cx);
                }
            }))
            .into_any_element()
    }

    fn render_status(&self, cx: &mut Context<Self>) -> Option<AnyElement> {
        let t = t(cx);
        Some(match &self.status {
            CliStatus::Ready(_) => return None,
            CliStatus::Looking => {
                containers_skeleton(t.docker_loading_containers, cx).into_any_element()
            }
            CliStatus::NotFound => {
                let buttons = vec![
                    Button::new("docker-choose-cli")
                        .small()
                        .primary()
                        .label(t.docker_choose_path)
                        .on_click(|_, _, cx| choose_cli(cx))
                        .into_any_element(),
                    Button::new("docker-install")
                        .small()
                        .outline()
                        .icon(IconName::ExternalLink)
                        .label(t.docker_get)
                        .on_click(|_, _, cx| cx.open_url(INSTALL_URL))
                        .into_any_element(),
                    self.retry_button(cx),
                ];
                self.render_note(
                    t.docker_not_found,
                    t.docker_not_found_body.into(),
                    None,
                    buttons,
                    cx,
                )
            }
            CliStatus::StartFailed(error) => self.render_note(
                t.docker_start_failed,
                t.docker_start_failed_body.into(),
                Some(error.clone().into()),
                vec![self.retry_button(cx)],
                cx,
            ),
            CliStatus::NotRunning(error) => {
                let buttons = vec![self.retry_button(cx)];
                let detail = (!error.is_empty()).then(|| SharedString::from(error.clone()));
                self.render_note(
                    t.docker_not_running,
                    t.docker_not_running_body.into(),
                    detail,
                    buttons,
                    cx,
                )
            }
        })
    }

    fn render_list(&self, now: Timestamp, cx: &mut Context<Self>) -> AnyElement {
        let t = t(cx);
        if self.containers.is_empty() {
            return self.render_note(
                t.docker_no_containers,
                t.docker_no_containers_body.into(),
                None,
                Vec::new(),
                cx,
            );
        }
        let folders: Vec<&str> = self.folders.iter().map(String::as_str).collect();
        let groups = docker::group(&self.containers, &folders);
        let mut rows: Vec<AnyElement> = Vec::new();
        for (index, group) in groups.iter().enumerate() {
            rows.push(self.render_group_header(index, group, cx));
            for container in &group.containers {
                rows.push(self.render_container(container, now, cx));
            }
        }
        v_flex()
            .id("docker-containers")
            .flex_1()
            .min_h_0()
            .overflow_y_scroll()
            .p_2()
            .gap_0p5()
            .children(rows)
            .into_any_element()
    }

    fn render_group_header(
        &self,
        index: usize,
        group: &Group,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let t = t(cx);
        let theme = cx.theme().clone();
        let project = group.compose_project();
        let busy = group
            .project
            .is_some_and(|name| self.busy.contains(&Target::Project(name.to_owned())));
        let any_up = group.containers.iter().any(|c| c.state.is_up());
        let all_up = group.containers.iter().all(|c| c.state.is_up());
        let title: SharedString = group.project.map_or_else(
            || t.docker_other_containers.into(),
            |name| name.to_owned().into(),
        );
        let actions = project.filter(|_| !busy).map(|project| {
            let button = |id: &'static str, icon: Icon, tooltip: &'static str| {
                look::row_icon_button((id, index), icon, tooltip)
            };
            let (up, stop, down) = (project.clone(), project.clone(), project);
            h_flex()
                .flex_none()
                .when(!all_up, |this| {
                    this.child(
                        button("project-up", IconName::Play.into(), t.docker_project_up).on_click(
                            cx.listener(move |this, _, _, cx| {
                                this.compose(ComposeAction::Up, up.clone(), cx)
                            }),
                        ),
                    )
                })
                .when(any_up, |this| {
                    this.child(
                        button(
                            "project-stop",
                            IconName::Square.into(),
                            t.docker_project_stop,
                        )
                        .on_click(cx.listener(move |this, _, _, cx| {
                            this.compose(ComposeAction::Stop, stop.clone(), cx)
                        })),
                    )
                })
                .child(
                    button(
                        "project-down",
                        gpui_kit::assets::IconName::Trash.into(),
                        t.docker_project_down,
                    )
                    .on_click(cx.listener(move |this, _, window, cx| {
                        this.confirm_down(down.clone(), window, cx)
                    })),
                )
        });
        let folder = group
            .containers
            .first()
            .and_then(|container| container.working_dir.clone())
            .filter(|_| group.project.is_some());
        h_flex()
            .id(("docker-group", index))
            .mt_2()
            .px_2()
            .py_1()
            .gap_2()
            .rounded_md()
            .when(group.here, |this| this.bg(theme.muted))
            .child(
                v_flex()
                    .flex_1()
                    .min_w_0()
                    .child(
                        h_flex()
                            .gap_1p5()
                            .min_w_0()
                            .child(
                                div()
                                    .min_w_0()
                                    .truncate()
                                    .text_xs()
                                    .font_semibold()
                                    .child(title),
                            )
                            .when(group.here, |this| {
                                this.child(
                                    div()
                                        .flex_none()
                                        .px_1p5()
                                        .rounded_full()
                                        .border_1()
                                        .border_color(theme.primary.opacity(0.5))
                                        .text_xs()
                                        .text_color(theme.primary)
                                        .child(t.docker_this_thread),
                                )
                            }),
                    )
                    .when_some(folder, |this, folder| {
                        this.child(
                            div()
                                .min_w_0()
                                .truncate()
                                .text_xs()
                                .text_color(theme.muted_foreground)
                                .child(folder),
                        )
                    }),
            )
            .when(busy, |this| this.child(Spinner::new().xsmall()))
            .children(actions)
            .into_any_element()
    }

    fn render_container(
        &self,
        container: &Container,
        now: Timestamp,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let t = t(cx);
        let theme = cx.theme().clone();
        let status = container.status();
        let color = tone_color(status.tone(), cx);
        let selected = self.selected.as_deref() == Some(container.id.as_str());
        let busy = self.busy.contains(&Target::Container(container.id.clone()));
        let mut state = status_label(status, t);
        if let Some(uptime) = container.uptime(now) {
            state = format!("{state}, {}", (t.docker_uptime)(uptime));
        }
        let id = container.id.clone();
        let button = |name: &'static str, icon: Icon, tooltip: &'static str| {
            look::row_icon_button(SharedString::from(format!("{name}-{id}")), icon, tooltip)
        };
        let actions = h_flex()
            .flex_none()
            .when(busy, |this| this.child(Spinner::new().xsmall()))
            .when(!busy, |this| {
                let (start, stop, restart) = (id.clone(), id.clone(), id.clone());
                let removed = container.clone();
                this.when(!container.state.is_up(), |this| {
                    this.child(
                        button("start", IconName::Play.into(), t.docker_start).on_click(
                            cx.listener(move |this, _, _, cx| {
                                cx.stop_propagation();
                                this.act(ContainerAction::Start, start.clone(), cx)
                            }),
                        ),
                    )
                })
                .when(container.state.is_up(), |this| {
                    this.child(
                        button("stop", IconName::Square.into(), t.docker_stop).on_click(
                            cx.listener(move |this, _, _, cx| {
                                cx.stop_propagation();
                                this.act(ContainerAction::Stop, stop.clone(), cx)
                            }),
                        ),
                    )
                    .child(
                        button("restart", IconName::RotateCw.into(), t.docker_restart).on_click(
                            cx.listener(move |this, _, _, cx| {
                                cx.stop_propagation();
                                this.act(ContainerAction::Restart, restart.clone(), cx)
                            }),
                        ),
                    )
                })
                .child(
                    button(
                        "remove",
                        gpui_kit::assets::IconName::Trash.into(),
                        t.docker_remove,
                    )
                    .on_click(cx.listener(move |this, _, window, cx| {
                        cx.stop_propagation();
                        this.confirm_remove(&removed, window, cx)
                    })),
                )
            });
        let ports = h_flex().gap_1().flex_wrap().children(
            container
                .ports
                .iter()
                .map(|port| port_chip(&container.id, port, cx)),
        );
        let select = container.id.clone();
        let (menu_id, menu_name) = (container.id.clone(), container.name.clone());
        let urls: Vec<String> = container.ports.iter().filter_map(Port::url).collect();
        h_flex()
            .id(SharedString::from(format!("container-{}", container.id)))
            // 8px and 6px in, the border's 1px included.
            .px(px(7.))
            .py(px(5.))
            .gap_2()
            .items_start()
            .cursor_pointer()
            .map(|this| look::picked(this, selected, cx))
            .on_click(cx.listener(move |this, _, _, cx| this.select(&select, cx)))
            .child(
                div()
                    .flex_none()
                    .mt(px(6.))
                    .size_2()
                    .rounded_full()
                    .bg(color),
            )
            .child(
                v_flex()
                    .flex_1()
                    .min_w_0()
                    .gap_0p5()
                    .child(
                        div()
                            .min_w_0()
                            .truncate()
                            .text_sm()
                            .font_medium()
                            .child(container.name.clone()),
                    )
                    .child(
                        h_flex()
                            .gap_2()
                            .min_w_0()
                            .text_xs()
                            .child(div().flex_none().text_color(color).child(state))
                            .child(
                                div()
                                    .min_w_0()
                                    .truncate()
                                    .text_color(theme.muted_foreground)
                                    .child(container.image.clone()),
                            ),
                    )
                    .when(!container.ports.is_empty(), |this| this.child(ports)),
            )
            .child(actions)
            .context_menu(move |menu, _, cx| {
                let t = crate::text::t(cx);
                let copy = |text: String| {
                    move |_: &ClickEvent, window: &mut Window, cx: &mut App| {
                        tern_ui::copy_feedback::copy_from_menu(
                            ClipboardItem::new_string(text.clone()),
                            window,
                            cx,
                        );
                    }
                };
                let menu = menu
                    .item(PopupMenuItem::new(t.docker_copy_id).on_click(copy(menu_id.clone())))
                    .item(PopupMenuItem::new(t.docker_copy_name).on_click(copy(menu_name.clone())));
                urls.iter().fold(menu, |menu, url| {
                    menu.item(
                        PopupMenuItem::new((t.docker_copy_url)(url)).on_click(copy(url.clone())),
                    )
                })
            })
            .into_any_element()
    }

    fn render_log(&self, cx: &mut Context<Self>) -> Option<AnyElement> {
        let id = self.selected.as_ref()?;
        let container = self.containers.iter().find(|c| &c.id == id)?;
        let t = t(cx);
        let theme = cx.theme().clone();
        let count = self.log.line_count();
        let note = if self.log_ended {
            Some((t.docker_log_stopped, theme.muted_foreground))
        } else if self.log.truncated() {
            Some((t.docker_log_cut, theme.muted_foreground))
        } else {
            None
        };
        let body = if count == 0 {
            div()
                .p_3()
                .text_xs()
                .text_color(theme.muted_foreground)
                .child(t.docker_log_empty)
                .into_any_element()
        } else {
            uniform_list(
                "docker-log",
                count,
                cx.processor(|this, range: std::ops::Range<usize>, _, cx| {
                    let background = look::code_surface(cx);
                    this.log
                        .lines()
                        .skip(range.start)
                        .take(range.len())
                        .map(|line| log_line(line, background, cx))
                        .collect()
                }),
            )
            .track_scroll(&self.log_scroll)
            .with_horizontal_sizing_behavior(ListHorizontalSizingBehavior::Unconstrained)
            .with_width_from_item(self.widest)
            .size_full()
            .into_any_element()
        };
        Some(
            v_flex()
                .flex_1()
                .min_h_0()
                .border_t_1()
                .border_color(theme.border)
                .child(
                    h_flex()
                        .flex_none()
                        .px_3()
                        .py_1()
                        .gap_2()
                        .border_b_1()
                        .border_color(theme.border)
                        .child(
                            div()
                                .flex_1()
                                .min_w_0()
                                .truncate()
                                .text_xs()
                                .font_semibold()
                                .child((t.docker_logs_of)(&container.name)),
                        )
                        .child(
                            look::row_icon_button(
                                "docker-close-log",
                                IconName::Close,
                                t.docker_close_logs,
                            )
                            .on_click(cx.listener(|this, _, _, cx| this.show_log(None, cx))),
                        ),
                )
                .when_some(note, |this, (note, color)| {
                    this.child(
                        div()
                            .flex_none()
                            .px_3()
                            .py_1()
                            .text_xs()
                            .text_color(color)
                            .child(note),
                    )
                })
                .child(
                    div()
                        .flex_1()
                        .min_h_0()
                        .bg(look::code_surface(cx))
                        .child(body),
                )
                .into_any_element(),
        )
    }
}

impl Render for DockerPanel {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        if let Some(status) = self.render_status(cx) {
            return v_flex().size_full().child(status);
        }
        let list = self.render_list(Timestamp::now(), cx);
        let log = self.render_log(cx);
        // Why an action failed lies over the top of the list, so the
        // containers stay where they are when it comes and goes.
        let error = self.error.clone().map(|error| {
            banner::layer().child(
                Banner::new("docker-error", BannerTone::Danger, error).on_dismiss(
                    t(cx).close,
                    cx.listener(|this, _, _, cx| {
                        this.error = None;
                        cx.notify();
                    }),
                ),
            )
        });
        v_flex()
            .size_full()
            .child(
                v_flex()
                    .relative()
                    .flex_1()
                    .min_h_0()
                    .child(list)
                    .children(error),
            )
            .children(log)
    }
}

fn containers_skeleton(label: &'static str, cx: &App) -> Stateful<Div> {
    use look::SkeletonShape::{Line, Pill};

    v_flex()
        .id("docker-containers-loading")
        .role(Role::ProgressIndicator)
        .aria_label(label)
        .size_full()
        .overflow_hidden()
        .p_2()
        .gap_0p5()
        .child(
            v_flex()
                .mt_2()
                .px_2()
                .py_1()
                .gap_1p5()
                .child(look::skeleton(Line, cx).w_24().h_2p5())
                .child(look::skeleton(Line, cx).w(px(144.)).max_w_full().h_2()),
        )
        .children([132., 96., 148., 112.].map(|width| {
            h_flex()
                .px_2()
                .py_1p5()
                .gap_2()
                .items_start()
                .child(look::skeleton(Pill, cx).size_2().mt_1().flex_none())
                .child(
                    v_flex()
                        .min_w_0()
                        .gap_1p5()
                        .child(look::skeleton(Line, cx).w(px(width)).max_w_full().h_2p5())
                        .child(
                            h_flex()
                                .gap_2()
                                .child(look::skeleton(Line, cx).w_12().h_2())
                                .child(look::skeleton(Line, cx).w_24().h_2()),
                        ),
                )
        }))
}

/// Feeds what the CLI's runtime reports to the panel.
fn follow(mut events: Events, cx: &mut Context<DockerPanel>) -> Task<()> {
    cx.spawn(async move |this, cx| {
        while let Some(event) = events.recv().await {
            if this.update(cx, |this, cx| this.receive(event, cx)).is_err() {
                // The panel is gone. Dropping `events` stops the runtime.
                break;
            }
        }
    })
}

/// Asks for the `docker` CLI with a file picker and keeps it in the
/// settings, which the tab and the settings page follow.
pub fn choose_cli(cx: &mut App) {
    let paths = cx.prompt_for_paths(PathPromptOptions {
        files: true,
        directories: false,
        multiple: false,
        prompt: Some(t(cx).docker_choose_prompt.into()),
    });
    cx.spawn(async move |cx| {
        let Ok(Ok(Some(paths))) = paths.await else {
            return;
        };
        if let Some(path) = paths.first() {
            let path = path.to_string_lossy().into_owned();
            cx.update(|cx| prefs::set_docker_cli(Some(path), cx));
        }
    })
    .detach();
}

/// A state as the tab names it.
pub fn status_label(status: Status, t: &Text) -> String {
    match status {
        Status::Running => t.docker_running.into(),
        Status::Starting => t.docker_starting.into(),
        Status::Unhealthy => t.docker_unhealthy.into(),
        Status::Restarting => t.docker_restarting.into(),
        Status::Paused => t.docker_paused.into(),
        Status::Created => t.docker_created.into(),
        Status::Exited(code) => (t.docker_exited)(code),
        Status::Dead => t.docker_dead.into(),
        Status::Removing => t.docker_removing.into(),
    }
}

/// The color a state's tone reads in, as the Pull Request tab draws its own.
fn tone_color(tone: Tone, cx: &App) -> Hsla {
    let theme = cx.theme();
    match tone {
        Tone::Success => theme.success,
        Tone::Warning => theme.warning,
        Tone::Danger => theme.danger,
        Tone::Muted => theme.muted_foreground,
        Tone::Merged => theme.magenta,
    }
}

/// A published port: one that opens in the browser, or its number alone
/// for one that does not.
fn port_chip(id: &str, port: &Port, cx: &App) -> AnyElement {
    let theme = cx.theme();
    let label = if port.host_port == port.container_port {
        port.host_port.to_string()
    } else {
        format!("{}→{}", port.host_port, port.container_port)
    };
    let chip = h_flex()
        .id(SharedString::from(format!(
            "port-{id}-{}-{:?}",
            port.host_port, port.protocol
        )))
        .px_1p5()
        .rounded_sm()
        .border_1()
        .border_color(theme.border)
        .text_xs()
        .font_family(theme.mono_font_family.clone());
    match port.url() {
        Some(url) => {
            let (hover, tooltip) = (look::hover_fill(cx), url.clone());
            chip.cursor_pointer()
                .text_color(theme.link)
                .hover(move |style| style.bg(hover))
                .live_tooltip(tooltip)
                .on_click(move |_, _, cx| {
                    cx.stop_propagation();
                    cx.open_url(&url)
                })
                .child(label)
                .into_any_element()
        }
        None => chip
            .text_color(theme.muted_foreground)
            .child(format!("{label}/{}", protocol_name(port)))
            .into_any_element(),
    }
}

fn protocol_name(port: &Port) -> &'static str {
    match port.protocol {
        docker::Protocol::Tcp => "tcp",
        docker::Protocol::Udp => "udp",
        docker::Protocol::Sctp => "sctp",
    }
}

/// The place in the log of its longest line.
fn widest_line(log: &LogBuffer) -> Option<usize> {
    log.lines()
        .map(|line| line.runs().iter().map(|run| run.text.len()).sum::<usize>())
        .enumerate()
        .max_by_key(|(_, len)| *len)
        .map(|(index, _)| index)
}

/// One line of a log in its colors.
fn log_line(line: &tern_command_output::Line, background: Hsla, cx: &App) -> AnyElement {
    let theme = cx.theme();
    let mut text = String::new();
    let mut spans = Vec::with_capacity(line.runs().len());
    for run in line.runs() {
        // A tab draws as nothing, so it takes a space's place.
        text.push_str(&run.text.replace('\t', " "));
        spans.push((run.text.len(), run.pen));
    }
    let highlights = tern_command_output::view::highlights(spans, background, cx);
    div()
        .px_3()
        .font_family(theme.mono_font_family.clone())
        .text_xs()
        .whitespace_nowrap()
        .child(StyledText::new(text).with_highlights(highlights))
        .into_any_element()
}
