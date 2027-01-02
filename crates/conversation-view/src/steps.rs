//! The steps the agent took between two messages, as the conversation shows
//! them: a group of steps under the line that sums them up, each step with
//! its status, its label and what it offers, and the detail it opens to, then
//! the images the group's steps opened. The thread view builds the groups
//! from the thread and keeps which are open; it hears what a group asks
//! through [`Host`].

use std::collections::HashSet;
use std::ops::Range;
use std::rc::Rc;

use gpui_kit::component::menu::{ContextMenuExt as _, PopupMenu, PopupMenuItem};
use gpui_kit::component::text::TextView;
use gpui_kit::component::*;
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;
use tern_command_output::{CommandOutput, Pen};
use tern_conversation::mcp::NoticeState;
use tern_conversation::timeline::{Tone, WorkStatus};
use tern_conversation::work_log::Action;
use tern_protocol::ids::RunId;
use tern_protocol::mcp::McpSignInStartInput;
use tern_protocol::thread::McpStartupFailure;
use tern_ui::long_text::{LongText, LongTextView};
use tern_ui::look::{self, Lucide, Spinner};

use crate::images::{self, ImageHost};
use crate::text::t;

/// The view the steps show in: it opens and closes steps and groups, signs
/// in to an MCP server a notice asks for, and continues a run a restart
/// cancelled. A step's images open in its viewer, as [`ImageHost`] says.
pub trait Host: ImageHost {
    /// Opens or closes `step`'s detail, asking the server for what `need`
    /// says the first time. `row` is the row the step is in, whose height
    /// changes.
    fn toggle_step(&mut self, step: SharedString, need: Need, row: usize, cx: &mut Context<Self>);

    /// Opens or closes the group whose first step is `group`.
    fn toggle_group(&mut self, group: SharedString, cx: &mut Context<Self>);

    /// Continues `run`, which a server restart cancelled.
    fn retry_restarted_run(&mut self, run: RunId, cx: &mut Context<Self>);

    /// Signs in to the MCP server `target` names, from the notice raised at
    /// `notice_at`.
    fn sign_in(
        &mut self,
        target: McpSignInStartInput,
        notice_at: Option<String>,
        cx: &mut Context<Self>,
    );

    /// The thread's folder, which relative paths of the images a step opened
    /// are under.
    fn folder(&self) -> Option<SharedString>;

    /// The text size the user chose, in pixels, which the images' room is
    /// measured in.
    fn text_size(cx: &App) -> f32;

    /// Hides the notices that `server` failed to start for `failure`, in
    /// every thread.
    fn mute_notices(server: &str, failure: McpStartupFailure, cx: &mut App);

    /// The switch to another Claude account on the notice of `run`, which a
    /// usage limit stopped, while it stays stopped. `step` names the notice.
    fn switch_account(step: &SharedString, run: &RunId, cx: &App) -> Option<AnyElement>;

    /// Asks where the folder of the thread's project is now, from the error of
    /// a run that did not find it.
    fn change_project_folder(&mut self, cx: &mut Context<Self>);
}

/// Steps between two messages, under one line or as one step.
#[derive(Debug, Clone, PartialEq)]
pub struct Group {
    /// The first step's id, which names the group for whether it is open.
    pub id: SharedString,
    pub steps: Rc<[Step]>,
    pub shape: GroupShape,
    /// Whether its steps show under its line.
    pub open: bool,
    /// The images its steps opened, as their paths.
    pub images: Rc<[SharedString]>,
}

#[derive(Debug, Clone, PartialEq)]
pub enum GroupShape {
    /// One step, shown as it is.
    Single,
    /// Several steps under one line: "명령 3개 실행함 및 파일 1개 읽음".
    Summary {
        text: SharedString,
        failed: usize,
        /// The one kind of step it holds, for its icon.
        action: Option<Action>,
    },
    /// The steps of the turn under way, under the one it is on.
    Live {
        label: SharedString,
        action: Action,
        running: bool,
    },
}

#[derive(Debug, Clone, PartialEq)]
pub struct Step {
    pub id: SharedString,
    pub label: SharedString,
    /// What kind of step it is, for its icon.
    pub action: Action,
    /// Whether it failed or was declined.
    pub failed: bool,
    pub detail: Option<StepDetail>,
    /// Whether the server holds more to show, fetched when the step opens.
    pub fetch: bool,
    pub status: WorkStatus,
    pub tone: Tone,
    /// The MCP server of a tool call, shown beside its tool.
    pub server: Option<SharedString>,
    /// For a notice that an MCP server needs the user to sign in.
    pub sign_in: Option<StepSignIn>,
    /// For a notice that an MCP server failed to start, the server and kind
    /// the user can hide its notices by.
    pub mute: Option<(SharedString, McpStartupFailure)>,
    /// For the error of a run a usage limit stopped, the run, whose notice
    /// offers to switch Claude accounts while it stays stopped.
    pub usage_limit: Option<RunId>,
    /// Whether it is the error of a run that did not find the project's folder,
    /// which offers to change it.
    pub folder_missing: bool,
    /// For the latest notice that a server restart cancelled a turn, while
    /// that turn can be continued, the run a retry continues.
    pub retry: Option<StepRetry>,
}

impl Step {
    /// Whether it has more to show than its line.
    pub fn opens(&self) -> bool {
        self.detail.is_some() || self.fetch
    }

    /// What opening it asks of the server.
    pub fn need(&self) -> Need {
        if self.fetch {
            Need::Fetch
        } else if self.status == WorkStatus::InProgress
            && matches!(self.detail, Some(StepDetail::Command { .. }))
        {
            Need::Follow
        } else {
            Need::Nothing
        }
    }
}

/// The run a restart notice's Retry continues, and whether a retry of it
/// went out.
#[derive(Debug, Clone, PartialEq)]
pub struct StepRetry {
    pub run: RunId,
    pub pending: bool,
}

/// An MCP server a notice asks the user to sign in to.
#[derive(Debug, Clone, PartialEq)]
pub struct StepSignIn {
    pub target: McpSignInStartInput,
    /// ISO 8601, the server's time: when the notice was raised.
    pub notice_at: Option<String>,
    pub state: NoticeState,
}

/// What a tool call was given, as the step shows it.
#[derive(Debug, Clone, PartialEq)]
pub enum StepInput {
    None,
    Text(LongText),
    /// An object's fields in order.
    Fields(Rc<[(SharedString, SharedString)]>),
}

#[derive(Debug, Clone, PartialEq)]
pub enum StepDetail {
    Text(SharedString),
    Code(LongText),
    Command {
        input: CommandLine,
        output: Option<CommandText>,
    },
    Diff(LongText),
    Tool {
        input: StepInput,
        output: Option<LongText>,
        /// Whether it returned an MCP app, which tern cannot show.
        app: bool,
    },
    Lines(LongText),
}

/// A command as its step shows it, after a prompt.
#[derive(Debug, Clone, PartialEq)]
pub struct CommandLine(LongText);

impl CommandLine {
    const PROMPT: &str = "$ ";

    /// The command `input`, reusing `old` when it is the same.
    pub fn shared(old: Option<&Self>, input: &str) -> Self {
        match old {
            Some(old) if old.input() == input => old.clone(),
            _ => Self(LongText::new(format!("{}{input}", Self::PROMPT))),
        }
    }

    /// The command itself.
    pub fn input(&self) -> &str {
        &self.0.as_str()[Self::PROMPT.len()..]
    }
}

impl From<&'static str> for CommandLine {
    fn from(input: &'static str) -> Self {
        Self::shared(None, input)
    }
}

/// A command's output, styled once when it arrives.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct CommandText {
    /// The output as the server keeps it, for a finished command. Empty for
    /// streamed output.
    pub source: SharedString,
    pub text: LongText,
    /// The styles of `text`, one after the other, each with where it ends.
    spans: Rc<[(usize, Pen)]>,
}

impl CommandText {
    /// The `output`, which comes after `old` as it streams in.
    pub fn new(source: SharedString, output: &CommandOutput, old: Option<&Self>) -> Self {
        let styled = output.styled();
        let mut end = 0;
        let spans: Rc<[_]> = (styled.spans.into_iter())
            .map(|(len, pen)| {
                end += len;
                (end, pen)
            })
            .collect();
        let text = match old {
            Some(old) => {
                let alike = alike(
                    (old.text.as_str(), &old.spans),
                    (styled.text.as_str(), &spans),
                );
                LongText::continuing(&old.text, styled.text, alike)
            }
            None => LongText::new(styled.text),
        };
        Self {
            source,
            text,
            spans,
        }
    }

    /// A finished command's output, reusing `old` when it came from the same text.
    pub fn finished(old: Option<&Self>, source: &str) -> Self {
        match old {
            Some(old) if old.source.as_ref() == source => old.clone(),
            _ => {
                let output = CommandOutput::finished(source);
                Self::new(source.to_owned().into(), &output, None)
            }
        }
    }
}

/// How many bytes two texts begin with that are the same in the same styles.
/// Each style comes with where it ends.
fn alike(one: (&str, &[(usize, Pen)]), other: (&str, &[(usize, Pen)])) -> usize {
    let text = (one.0.bytes().zip(other.0.bytes()))
        .take_while(|(one, other)| one == other)
        .count();
    let mut styled = 0;
    for ((end, pen), (other_end, other_pen)) in one.1.iter().zip(other.1) {
        if pen != other_pen {
            break;
        }
        styled = *end.min(other_end);
        if end != other_end {
            break;
        }
    }
    text.min(styled)
}

/// What opening a step asks of the server.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Need {
    Nothing,
    /// The item whole, for what the stream left out.
    Fetch,
    /// The output of the running command, as it streams.
    Follow,
}

/// The icon of a kind of step, as upstream's `toolGroupSummaryIconName`.
fn action_icon(action: Option<Action>) -> Lucide {
    match action {
        Some(Action::Thinking) => Lucide::Brain,
        Some(Action::Command) => Lucide::Terminal,
        Some(Action::Read) => Lucide::Eye,
        Some(Action::Edit) => Lucide::SquarePen,
        Some(Action::CodeSearch) => Lucide::Search,
        Some(Action::WebSearch) => Lucide::Globe,
        Some(Action::Subagent) => Lucide::Bot,
        Some(Action::ThreadCreate) => Lucide::MessagesSquare,
        Some(Action::Approval) => Lucide::MessageCircle,
        Some(Action::Mcp | Action::Tool) => Lucide::Wrench,
        Some(Action::Update) => Lucide::Zap,
        None => Lucide::Hammer,
    }
}

/// A group of steps: one step as it is, or a line that sums them up and
/// opens to show each, then the images they opened.
pub fn render_group<V: Host>(
    row: usize,
    group: &Group,
    expanded: &HashSet<SharedString>,
    view: &WeakEntity<V>,
    cx: &App,
) -> AnyElement {
    let steps = || {
        group
            .steps
            .iter()
            .map(|step| render_step(row, step, expanded.contains(&step.id), view, cx))
    };
    let header = match &group.shape {
        GroupShape::Single => None,
        GroupShape::Summary {
            text,
            failed,
            action,
        } => Some(group_line(
            group,
            action_icon(*action),
            text.clone(),
            *failed,
            false,
            view,
            cx,
        )),
        GroupShape::Live {
            label,
            action,
            running,
        } => Some(group_line(
            group,
            action_icon(Some(*action)),
            label.clone(),
            0,
            *running,
            view,
            cx,
        )),
    };
    let show_steps = header.is_none() || group.open;
    v_flex()
        .children(header)
        .when(show_steps, |this| this.children(steps()))
        .when(!group.images.is_empty(), |this| {
            this.child(render_images(row, &group.images, view, cx))
        })
        .into_any_element()
}

/// A group's own line: its icon, what it did, how many steps failed, and a
/// chevron. The line of the turn under way names the step it is on, with a
/// spinner while that step runs.
fn group_line<V: Host>(
    group: &Group,
    icon: Lucide,
    label: SharedString,
    failed: usize,
    running: bool,
    view: &WeakEntity<V>,
    cx: &App,
) -> AnyElement {
    let theme = cx.theme();
    let live = matches!(group.shape, GroupShape::Live { .. });
    let hover = SharedString::from(format!("group-{}", group.id));
    let (view, id) = (view.clone(), group.id.clone());
    // Upstream's `WorkLogLine`: a 24px icon slot, then the label, in a row
    // at least 24px high, with no fill on hover.
    h_flex()
        .id(SharedString::from(format!("group-line-{}", group.id)))
        .group(hover.clone())
        .gap_1p5()
        .min_w_0()
        .min_h_6()
        .px(px(2.))
        .py_0p5()
        .rounded_md()
        .text_sm()
        .line_height(relative(1.625))
        .cursor_pointer()
        .child(h_flex().flex_none().w_6().justify_center().child(
            Icon::new(icon).size_4().text_color(if live {
                theme.foreground
            } else {
                theme.muted_foreground
            }),
        ))
        .child(
            div()
                .min_w_0()
                .truncate()
                .text_color(if live {
                    theme.foreground
                } else {
                    theme.muted_foreground
                })
                .child(label),
        )
        .when(running, |this| {
            this.child(
                div()
                    .flex_none()
                    .child(Spinner::new().xsmall().color(theme.muted_foreground)),
            )
        })
        .when(failed > 0, |this| {
            this.child(
                h_flex()
                    .flex_none()
                    .gap_1()
                    .text_xs()
                    .text_color(theme.danger)
                    .child(Icon::new(Lucide::CircleX).size_3())
                    .child((t(cx).steps_failed)(failed)),
            )
        })
        .child(
            div()
                .id(SharedString::from(format!("group-chevron-{}", group.id)))
                .flex_none()
                .text_color(theme.muted_foreground)
                .when(!group.open, |this| {
                    this.invisible()
                        .group_hover(hover.clone(), |style| style.visible())
                })
                .child(
                    Icon::new(if group.open {
                        Lucide::ChevronDown
                    } else {
                        Lucide::ChevronRight
                    })
                    .size_3p5(),
                ),
        )
        .on_click(move |_, _, cx| {
            let id = id.clone();
            // The view outlives its list, so the update only fails while it closes.
            let _ = view.update(cx, |view, cx| view.toggle_group(id, cx));
        })
        .into_any_element()
}

/// The images a group's steps opened, as upstream's
/// `ViewedImagesTimelineRow`: thumbnails at most 10rem high in their own
/// shape, which open in the viewer among the group's other images. A path
/// the thread's folder does not hold shows nothing.
fn render_images<V: Host>(
    row: usize,
    images: &[SharedString],
    view: &WeakEntity<V>,
    cx: &App,
) -> AnyElement {
    let Some(view) = view.upgrade().map(|view| view.read(cx)) else {
        return div().into_any_element();
    };
    let (folder, asks) = (view.folder(), &view.images().asks);
    let gallery: images::Items = images
        .iter()
        .filter_map(|path| image_path(path, folder.as_deref()))
        .map(images::ViewerItem::file)
        .collect();
    let rem = V::text_size(cx);
    let most = tern_conversation::image_viewer::Extent::new(30. * rem, 10. * rem);
    h_flex()
        .flex_wrap()
        .items_start()
        .gap_2()
        .pt_1()
        .px(px(2.))
        .children(gallery.iter().enumerate().filter_map(|(index, item)| {
            let id = SharedString::from(format!("step-image-{row}-{index}"));
            let thumbnail = images::thumbnail(id, item, most, cx)?;
            Some(images::viewable(thumbnail, &gallery, index, asks))
        }))
        .into_any_element()
}

/// Where an image a step opened is on this computer: its path, under the
/// thread's folder when relative, or `None` when it is not there.
pub(crate) fn image_path(path: &str, folder: Option<&str>) -> Option<std::path::PathBuf> {
    let path = std::path::Path::new(path);
    let path = if path.is_absolute() {
        path.to_path_buf()
    } else {
        std::path::Path::new(folder?).join(path)
    };
    path.is_file().then_some(path)
}

/// Ported from `WorkLogRow` in `upstream/apps/web`, as one line per step.
fn render_step<V: Host>(
    row: usize,
    step: &Step,
    expanded: bool,
    view: &WeakEntity<V>,
    cx: &App,
) -> impl IntoElement + use<V> {
    let theme = cx.theme();
    // Upstream's work row: the status, then the label in muted text that
    // brightens on hover, then a chevron at the end when there is more to
    // show.
    let status = match (&step.sign_in, step.status) {
        (Some(sign_in), _) => sign_in_status(&sign_in.state, cx),
        (None, WorkStatus::InProgress) => Spinner::new()
            .xsmall()
            .color(theme.muted_foreground)
            .into_any_element(),
        // An error or a notice says what it is by its color.
        (None, _) if step.tone == Tone::Error => Icon::new(Lucide::CircleAlert)
            .size_4()
            .text_color(theme.danger)
            .into_any_element(),
        (None, _) if step.tone == Tone::Warning => Icon::new(Lucide::CircleAlert)
            .size_4()
            .text_color(theme.warning)
            .into_any_element(),
        // A step shows what kind it is, as upstream's tool icons, in the
        // danger color when it failed.
        (None, WorkStatus::Completed | WorkStatus::Idle | WorkStatus::Failed) => {
            Icon::new(match (step.tone, step.action) {
                (Tone::Info, Action::Update) => Lucide::Zap,
                (_, action) => action_icon(Some(action)),
            })
            .size_4()
            .text_color(if step.failed {
                theme.danger
            } else {
                theme.muted_foreground
            })
            .into_any_element()
        }
        (None, WorkStatus::Declined | WorkStatus::Stopped) => Icon::new(Lucide::Ban)
            .size_3p5()
            .text_color(theme.warning)
            .into_any_element(),
    };
    let label_color = match step.tone {
        Tone::Error => theme.danger,
        Tone::Warning => theme.warning,
        _ if step.status == WorkStatus::InProgress => theme.foreground,
        _ => theme.muted_foreground,
    };
    let group = SharedString::from(format!("step-{}", step.id));
    let line = h_flex()
        .id(step.id.clone())
        .group(group.clone())
        .gap_1p5()
        .min_w_0()
        .min_h_6()
        .px(px(2.))
        .py_0p5()
        .rounded_md()
        .text_sm()
        .line_height(relative(1.625))
        .child(
            div()
                .flex_none()
                .w_6()
                .h_4()
                .flex()
                .items_center()
                .justify_center()
                .child(status),
        )
        .map(|this| match &step.sign_in {
            Some(sign_in) => this.child(sign_in_label(sign_in, cx)),
            None => this.child(
                div()
                    .min_w_0()
                    .truncate()
                    .text_color(label_color)
                    .child(step.label.clone()),
            ),
        })
        .when_some(step.server.clone(), |this, server| {
            this.child(
                div()
                    .flex_none()
                    .text_xs()
                    .text_color(theme.muted_foreground)
                    .child(server),
            )
        })
        .when_some(
            step.sign_in
                .as_ref()
                .and_then(|sign_in| sign_in_action(row, sign_in, view, cx)),
            |this, action| this.child(action),
        )
        .when_some(switch_account_action::<V>(step, cx), |this, action| {
            this.child(action)
        })
        .when_some(change_folder_action(row, step, view, cx), |this, action| {
            this.child(action)
        })
        .when_some(step.mute.as_ref(), |this, (server, failure)| {
            this.child(mute_action::<V>(row, server, *failure, cx))
        })
        .when_some(
            step.retry
                .as_ref()
                .map(|retry| restart_retry_action(row, retry, view, cx)),
            |this, action| this.child(action),
        )
        .when(step.opens(), |this| {
            let need = step.need();
            let (view, id) = (view.clone(), step.id.clone());
            let foreground = theme.foreground;
            this.cursor_pointer()
                .child(
                    // At the row's end, always shown, as upstream's work
                    // rows end with their disclosure.
                    div()
                        .flex_none()
                        .ml_auto()
                        .pl_2()
                        .text_color(theme.muted_foreground)
                        .child(
                            Icon::new(if expanded {
                                Lucide::ChevronDown
                            } else {
                                Lucide::ChevronRight
                            })
                            .size_3p5(),
                        ),
                )
                .on_click(move |_, _, cx| {
                    let id = id.clone();
                    // The view outlives its list, so the update only fails while it closes.
                    let _ = view.update(cx, |view, cx| view.toggle_step(id, need, row, cx));
                })
                .group_hover(group.clone(), move |style| style.text_color(foreground))
        });
    let line = match &step.detail {
        Some(StepDetail::Command { input, output }) => {
            let (input, output) = (input.clone(), output.clone());
            line.context_menu(move |menu, _, cx| {
                command_menu(
                    menu,
                    input.input(),
                    output.as_ref().map(|output| output.text.as_str()),
                    cx,
                )
            })
            .into_any_element()
        }
        _ => line.into_any_element(),
    };
    let mono = theme.mono_font_family.clone();
    let detail = step.detail.as_ref().filter(|_| expanded).map(|detail| {
        let body = div()
            .ml(px(28.))
            .px_3()
            .py_2()
            .rounded(px(look::RADIUS_LG))
            .border_1()
            .border_color(look::code_border(cx))
            .bg(look::code_surface(cx))
            .text_xs()
            .whitespace_normal();
        match detail {
            StepDetail::Code(text) => body
                .font_family(mono.clone())
                .child(LongTextView::new(text.clone()))
                .into_any_element(),
            StepDetail::Command { input, output } => body
                .font_family(mono.clone())
                .child(div().child(LongTextView::new(input.0.clone())))
                .when_some(output.as_ref(), |this, output| {
                    this.child(
                        div()
                            .mt_2()
                            .text_color(theme.muted_foreground)
                            .child(styled_output(output)),
                    )
                })
                .when(output.is_none() && step.fetch, |this| {
                    this.child(
                        div()
                            .mt_2()
                            .text_color(theme.muted_foreground)
                            .child(t(cx).loading_output),
                    )
                })
                .into_any_element(),
            StepDetail::Lines(text) => body
                .font_family(mono.clone())
                .child(LongTextView::new(text.clone()))
                .into_any_element(),
            StepDetail::Tool { input, output, app } => body
                .font_family(mono.clone())
                .map(|this| match input {
                    StepInput::None => this,
                    StepInput::Text(text) => {
                        this.child(div().child(LongTextView::new(text.clone())))
                    }
                    // Each field's name in muted text, then its value, as upstream lists them.
                    StepInput::Fields(fields) => this.child(v_flex().gap_0p5().children(
                        fields.iter().map(|(key, value)| {
                            h_flex()
                                .items_start()
                                .gap_2()
                                .child(
                                    div()
                                        .flex_none()
                                        .text_color(theme.muted_foreground)
                                        .child(key.clone()),
                                )
                                .child(div().min_w_0().child(value.clone()))
                        }),
                    )),
                })
                .when_some(output.clone(), |this, output| {
                    this.child(
                        div()
                            .when(*input != StepInput::None, |this| this.mt_2())
                            .text_color(theme.muted_foreground)
                            .child(LongTextView::new(output)),
                    )
                })
                .when(*app, |this| {
                    this.child(
                        h_flex()
                            .mt_2()
                            .gap_1p5()
                            .items_start()
                            .font_family(theme.font_family.clone())
                            .text_color(theme.muted_foreground)
                            .child(Icon::new(Lucide::AppWindow).size_3p5().flex_none().mt_0p5())
                            .child(div().min_w_0().child(t(cx).mcp_app_note)),
                    )
                })
                .when(output.is_none() && step.fetch, |this| {
                    this.child(
                        div()
                            .mt_2()
                            .text_color(theme.muted_foreground)
                            .child(t(cx).loading_output),
                    )
                })
                .into_any_element(),
            StepDetail::Diff(text) => body
                .font_family(mono.clone())
                .when(!text.as_str().is_empty(), |this| {
                    this.child(changed_lines(text))
                })
                .into_any_element(),
            StepDetail::Text(text) => body
                .text_color(theme.muted_foreground)
                .child(
                    TextView::markdown(
                        SharedString::from(format!("{}-detail", step.id)),
                        text.clone(),
                    )
                    .image_source(|uri| crate::images::markdown_image(uri, None, false))
                    .selectable(true),
                )
                .into_any_element(),
        }
    });
    // A diff the stream left out has nothing to show until it arrives.
    let loading = (expanded && step.fetch && step.detail.is_none()).then(|| {
        div()
            .ml(px(28.))
            .text_xs()
            .text_color(theme.muted_foreground)
            .child(t(cx).loading)
    });
    v_flex()
        .gap_1()
        .child(line)
        .children(detail)
        .children(loading)
}

/// A command's output in its colors and styles, on the step's background.
fn styled_output(output: &CommandText) -> LongTextView {
    let spans = output.spans.clone();
    LongTextView::new(output.text.clone()).styled(move |part, cx| {
        let pens = pens(&spans, part);
        tern_command_output::view::highlights(pens, look::code_surface(cx), cx)
    })
}

/// How many bytes of `part` are in which style, one after the other. `spans`
/// are the styles of the whole text, each with where it ends.
fn pens(spans: &[(usize, Pen)], part: Range<usize>) -> impl Iterator<Item = (usize, Pen)> {
    let first = spans.partition_point(|(end, _)| *end <= part.start);
    let mut at = part.start;
    spans[first..].iter().map_while(move |(end, pen)| {
        let from = std::mem::replace(&mut at, *end);
        (from < part.end).then(|| ((*end).min(part.end) - from, *pen))
    })
}

/// A change, each of its lines in the color of what it says.
fn changed_lines(change: &LongText) -> LongTextView {
    let text = change.clone();
    let lines = LongTextView::new(change.clone()).blocks();
    lines.styled(move |part, cx| {
        let theme = cx.theme();
        let line = &text.as_str()[part];
        let color = if line.starts_with("+++") || line.starts_with("---") {
            theme.muted_foreground
        } else if line.starts_with('+') {
            theme.success
        } else if line.starts_with('-') {
            theme.danger
        } else if line.starts_with("@@") {
            theme.info
        } else {
            theme.foreground
        };
        vec![(0..line.len(), color.into())]
    })
}

/// A sign-in notice's status: a key while it needs a sign-in, a spinner
/// while one is under way, and how the last one ended.
fn sign_in_status(state: &NoticeState, cx: &App) -> AnyElement {
    let theme = cx.theme();
    match state {
        NoticeState::Needed => Icon::new(Lucide::KeyRound)
            .size_3p5()
            .text_color(theme.warning)
            .into_any_element(),
        NoticeState::Running => Spinner::new()
            .xsmall()
            .color(theme.muted_foreground)
            .into_any_element(),
        NoticeState::Failed(_) => Icon::new(Lucide::CircleX)
            .size_3p5()
            .text_color(theme.danger)
            .into_any_element(),
        NoticeState::SignedIn => Icon::new(Lucide::Check)
            .size_3()
            .text_color(theme.success)
            .into_any_element(),
    }
}

/// A sign-in notice's sentence, built from its server's name, which stands
/// out from the rest, then why the last attempt failed, if it did.
fn sign_in_label(sign_in: &StepSignIn, cx: &App) -> AnyElement {
    let t = t(cx);
    let theme = cx.theme();
    let (before, after) = match &sign_in.state {
        NoticeState::Needed => t.mcp_needs_sign_in,
        NoticeState::Running => t.mcp_signing_in,
        NoticeState::Failed(_) => t.mcp_sign_in_failed,
        NoticeState::SignedIn => t.mcp_signed_in,
    };
    let reason = match &sign_in.state {
        NoticeState::Failed(reason) => Some(
            div()
                .min_w_0()
                .truncate()
                .text_xs()
                .text_color(theme.danger)
                .child(SharedString::from(reason.clone())),
        ),
        _ => None,
    };
    h_flex()
        .min_w_0()
        .gap_2()
        .child({
            let server = &sign_in.target.server;
            let text = format!("{before}{server}{after}");
            let name = HighlightStyle {
                color: Some(theme.foreground),
                font_weight: Some(FontWeight::MEDIUM),
                ..Default::default()
            };
            let range = before.len()..before.len() + server.len();
            div()
                .min_w_0()
                .truncate()
                .text_color(theme.muted_foreground)
                .child(StyledText::new(text).with_highlights([(range, name)]))
        })
        .children(reason)
        .into_any_element()
}

/// What a sign-in notice offers: Sign In while it needs one, Try Again once
/// one failed, and nothing while one is under way or done, as upstream's
/// `McpSignInAction`.
fn sign_in_action<V: Host>(
    row: usize,
    sign_in: &StepSignIn,
    view: &WeakEntity<V>,
    cx: &App,
) -> Option<AnyElement> {
    let t = t(cx);
    let (icon, label) = match sign_in.state {
        NoticeState::Needed => (Lucide::KeyRound, t.mcp_sign_in),
        NoticeState::Failed(_) => (Lucide::RotateCcw, t.mcp_try_again),
        NoticeState::Running | NoticeState::SignedIn => return None,
    };
    let (view, target, at) = (
        view.clone(),
        sign_in.target.clone(),
        sign_in.notice_at.clone(),
    );
    Some(
        look::row_button(("mcp-sign-in", row), icon, label)
            .flex_none()
            .tooltip((t.mcp_sign_in_title)(&sign_in.target.server))
            .on_click(move |_, _, cx| {
                cx.stop_propagation();
                let (target, at) = (target.clone(), at.clone());
                let _ = view.update(cx, |view, cx| view.sign_in(target, at, cx));
            })
            .into_any_element(),
    )
}

/// On a notice that an MCP server failed to start: hides that server's
/// notices of this kind in every thread, which Settings shows again.
fn mute_action<V: Host>(
    row: usize,
    server: &SharedString,
    failure: McpStartupFailure,
    cx: &App,
) -> AnyElement {
    let t = t(cx);
    let server = server.clone();
    look::row_button(("mcp-notice-mute", row), Lucide::BellOff, t.mcp_notice_mute)
        .flex_none()
        .tooltip((t.mcp_notice_mute_title)(&server))
        .on_click(move |_, _, cx| {
            cx.stop_propagation();
            V::mute_notices(&server, failure, cx);
        })
        .into_any_element()
}

/// On the latest notice that a server restart cancelled a turn, while the
/// turn can be continued: Retry, which continues it as the server's own
/// continuation does, spinning until the run starts or the server refuses.
fn restart_retry_action<V: Host>(
    row: usize,
    retry: &StepRetry,
    view: &WeakEntity<V>,
    cx: &App,
) -> AnyElement {
    let t = t(cx);
    let label = if retry.pending {
        t.restart_retrying
    } else {
        t.restart_retry
    };
    let (view, run) = (view.clone(), retry.run.clone());
    look::row_button(("restart-retry", row), Lucide::RotateCcw, label)
        .flex_none()
        .loading(retry.pending)
        .disabled(retry.pending)
        .tooltip(t.restart_retry_title)
        .on_click(move |_, _, cx| {
            cx.stop_propagation();
            let run = run.clone();
            let _ = view.update(cx, |view, cx| view.retry_restarted_run(run, cx));
        })
        .into_any_element()
}

/// On the notice of a Claude run a usage limit stopped, while it stays
/// stopped: a switch to another account, or a way to add one.
fn switch_account_action<V: Host>(step: &Step, cx: &App) -> Option<AnyElement> {
    let run = step.usage_limit.as_ref()?;
    V::switch_account(&step.id, run, cx)
}

/// On the error of a run that did not find the project's folder, while the
/// project still has that folder: a way to change it.
fn change_folder_action<V: Host>(
    row: usize,
    step: &Step,
    view: &WeakEntity<V>,
    cx: &App,
) -> Option<AnyElement> {
    let Some(StepDetail::Text(error)) = step.detail.as_ref().filter(|_| step.folder_missing) else {
        return None;
    };
    let folder = view.upgrade()?.read(cx).folder()?;
    // Only the message names the folder, with a sentence after it.
    if !error.contains(&format!(": {folder}. ")) {
        return None;
    }
    let view = view.clone();
    let button = look::row_button(
        ("change-project-folder", row),
        Lucide::Folder,
        t(cx).change_folder,
    );
    Some(
        button
            .flex_none()
            .on_click(move |_, _, cx| {
                cx.stop_propagation();
                let _ = view.update(cx, |view, cx| view.change_project_folder(cx));
            })
            .into_any_element(),
    )
}

/// The menu of a command step: its command, and its output once known.
fn command_menu(menu: PopupMenu, input: &str, output: Option<&str>, cx: &App) -> PopupMenu {
    let t = t(cx);
    let input = input.to_owned();
    let output = output.map(str::to_owned);
    menu.item(
        PopupMenuItem::new(t.copy_command).on_click(move |_, window, cx| {
            tern_ui::copy_feedback::copy_from_menu(
                ClipboardItem::new_string(input.clone()),
                window,
                cx,
            );
        }),
    )
    .when_some(output, |menu, output| {
        menu.item(
            PopupMenuItem::new(t.copy_output).on_click(move |_, window, cx| {
                tern_ui::copy_feedback::copy_from_menu(
                    ClipboardItem::new_string(output.clone()),
                    window,
                    cx,
                );
            }),
        )
    })
}

#[cfg(test)]
mod tests {
    use tern_command_output::{CommandOutput, Pen};

    use super::{CommandText, alike, pens};

    #[test]
    fn a_line_of_the_output_has_the_colors_it_has_in_the_whole() {
        let source = "plain \x1b[31mred\nred\x1b[0m\n\n\x1b[1mbold\x1b[0m end";
        let output = CommandText::new("".into(), &CommandOutput::finished(source), None);
        let text = output.text.as_str();
        assert_eq!(text, "plain red\nred\n\nbold end");
        let whole: Vec<Pen> = pens(&output.spans, 0..text.len())
            .flat_map(|(len, pen)| std::iter::repeat_n(pen, len))
            .collect();
        assert_eq!(whole.len(), text.len());
        assert!(whole[0].is_plain() && !whole[6].is_plain() && whole[6] != whole[15]);
        for start in 0..text.len() {
            for end in start..=text.len() {
                let part: Vec<Pen> = pens(&output.spans, start..end)
                    .flat_map(|(len, pen)| {
                        assert!(len > 0);
                        std::iter::repeat_n(pen, len)
                    })
                    .collect();
                assert_eq!(part, whole[start..end], "{start}..{end}");
            }
        }
    }

    #[test]
    fn an_output_is_alike_up_to_its_first_other_letter_or_style() {
        let (plain, bold) = (Pen::default(), {
            let output = CommandOutput::finished("\x1b[1mbold\x1b[0m");
            output.styled().spans[0].1
        });
        for (one, other, same) in [
            (("ab\nc", vec![(4, plain)]), ("ab\ncd", vec![(5, plain)]), 4),
            (("ab\nc", vec![(4, plain)]), ("ab\nx", vec![(4, plain)]), 3),
            // A line that was drawn over in bold.
            (
                ("ab\nc", vec![(4, plain)]),
                ("ab\nc", vec![(3, plain), (4, bold)]),
                3,
            ),
            (("ab", vec![(2, bold)]), ("ab", vec![(2, plain)]), 0),
            (("", vec![]), ("ab", vec![(2, plain)]), 0),
        ] {
            assert_eq!(alike((one.0, &one.1), (other.0, &other.1)), same);
        }
    }
}
