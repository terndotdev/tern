//! How the state of a run, a step, a definition or a schedule looks: an icon and
//! the color of its word.
//! The word always stands beside them, so a state reads without its color.

use gpui_kit::component::*;
use gpui_kit::*;
use tern_protocol::workflow::WorkflowStepKind;
use tern_scheduled::workflows::State;
use tern_scheduled::workflows::state::library::DefinitionState;
use tern_scheduled::workflows::state::schedules::ScheduleState;
use tern_scheduled::workflows::steps::StepState;
use tern_ui::look::{Lucide, Spinner};

enum Mark {
    Working,
    Icon(Lucide),
}

/// What a state means for the user.
#[derive(Debug, Clone, Copy)]
enum Tone {
    /// It asks for them.
    Attention,
    /// Something works on it now.
    Busy,
    Good,
    Bad,
    Plain,
    Quiet,
}

impl Tone {
    fn color(self, cx: &App) -> Hsla {
        let theme = cx.theme();
        match self {
            Self::Attention => theme.warning,
            // As a thread at work in the sidebar.
            Self::Busy => theme.info,
            Self::Good => theme.success,
            Self::Bad => theme.danger,
            Self::Plain => theme.foreground,
            Self::Quiet => theme.muted_foreground,
        }
    }
}

fn run(state: State) -> (Mark, Tone) {
    match state {
        State::NeedsYou => (
            Mark::Icon(Lucide::MessageCircleQuestionMark),
            Tone::Attention,
        ),
        State::Working => (Mark::Working, Tone::Busy),
        State::Queued | State::Waiting => (Mark::Icon(Lucide::Clock3), Tone::Quiet),
        // A step that failed paused it.
        State::Paused => (Mark::Icon(Lucide::CircleAlert), Tone::Attention),
        State::Completed => (Mark::Icon(Lucide::CircleCheck), Tone::Good),
        State::Stopped => (Mark::Icon(Lucide::CircleStop), Tone::Quiet),
        State::Skipped => (Mark::Icon(Lucide::CircleSlash), Tone::Quiet),
        State::Cancelled => (Mark::Icon(Lucide::CircleX), Tone::Quiet),
        State::Unknown => (Mark::Icon(Lucide::CircleDot), Tone::Quiet),
    }
}

fn step(state: StepState) -> (Mark, Tone) {
    match state {
        StepState::Pending => (Mark::Icon(Lucide::CircleDashed), Tone::Quiet),
        StepState::Queued => (Mark::Icon(Lucide::Clock3), Tone::Quiet),
        StepState::Paused => (Mark::Icon(Lucide::CirclePause), Tone::Attention),
        StepState::Working => (Mark::Working, Tone::Busy),
        StepState::Waiting => (Mark::Icon(Lucide::Hourglass), Tone::Plain),
        StepState::NeedsYou => (
            Mark::Icon(Lucide::MessageCircleQuestionMark),
            Tone::Attention,
        ),
        StepState::Completed => (Mark::Icon(Lucide::CircleCheck), Tone::Good),
        StepState::Failed => (Mark::Icon(Lucide::CircleX), Tone::Bad),
        StepState::Interrupted => (Mark::Icon(Lucide::TriangleAlert), Tone::Attention),
        StepState::Ended => (Mark::Icon(Lucide::CircleStop), Tone::Quiet),
        StepState::NeverRan => (Mark::Icon(Lucide::CircleSlash), Tone::Quiet),
        StepState::Unknown => (Mark::Icon(Lucide::CircleDot), Tone::Quiet),
    }
}

fn definition(state: DefinitionState) -> (Mark, Tone) {
    match state {
        DefinitionState::Draft => (Mark::Icon(Lucide::CircleDashed), Tone::Attention),
        DefinitionState::Approved => (Mark::Icon(Lucide::CircleCheck), Tone::Good),
        DefinitionState::Changed => (Mark::Icon(Lucide::CircleAlert), Tone::Attention),
        DefinitionState::Invalid => (Mark::Icon(Lucide::CircleX), Tone::Bad),
        DefinitionState::Missing => (Mark::Icon(Lucide::CircleSlash), Tone::Quiet),
        DefinitionState::Unknown => (Mark::Icon(Lucide::CircleDot), Tone::Quiet),
    }
}

fn schedule(state: ScheduleState) -> (Mark, Tone) {
    match state {
        ScheduleState::On => (Mark::Icon(Lucide::CalendarClock), Tone::Good),
        ScheduleState::Skipped => (Mark::Icon(Lucide::CalendarClock), Tone::Attention),
        ScheduleState::Off => (Mark::Icon(Lucide::CirclePause), Tone::Quiet),
        ScheduleState::Retired => (Mark::Icon(Lucide::CircleAlert), Tone::Attention),
    }
}

pub(super) fn schedule_color(state: ScheduleState, cx: &App) -> Hsla {
    schedule(state).1.color(cx)
}

pub(super) fn schedule_icon(state: ScheduleState, cx: &App) -> AnyElement {
    icon(schedule(state), cx)
}

pub(super) fn definition_color(state: DefinitionState, cx: &App) -> Hsla {
    definition(state).1.color(cx)
}

pub(super) fn definition_icon(state: DefinitionState, cx: &App) -> AnyElement {
    icon(definition(state), cx)
}

pub(crate) fn run_color(state: State, cx: &App) -> Hsla {
    run(state).1.color(cx)
}

pub(crate) fn step_color(state: StepState, cx: &App) -> Hsla {
    step(state).1.color(cx)
}

pub(crate) fn run_icon(state: State, cx: &App) -> AnyElement {
    icon(run(state), cx)
}

pub(super) fn step_icon(state: StepState, cx: &App) -> AnyElement {
    icon(step(state), cx)
}

/// 12px, beside a word of `text_xs`, as in a thread's row.
pub(super) fn small_run_icon(state: State, cx: &App) -> AnyElement {
    small(run(state), cx)
}

pub(super) fn small_step_icon(state: StepState, cx: &App) -> AnyElement {
    small(step(state), cx)
}

fn small((mark, tone): (Mark, Tone), cx: &App) -> AnyElement {
    let color = tone.color(cx);
    match mark {
        Mark::Working => Spinner::new().xsmall().color(color).into_any_element(),
        Mark::Icon(icon) => Icon::new(icon)
            .size_3()
            .flex_none()
            .text_color(color)
            .into_any_element(),
    }
}

/// What a step is, beside its word.
pub(super) fn kind_icon(kind: WorkflowStepKind) -> Lucide {
    match kind {
        WorkflowStepKind::Step => Lucide::Server,
        WorkflowStepKind::Wait => Lucide::RadioTower,
        WorkflowStepKind::Agent => Lucide::Bot,
        WorkflowStepKind::Ask => Lucide::UserRound,
        WorkflowStepKind::Sleep => Lucide::Timer,
        WorkflowStepKind::Queue => Lucide::ListOrdered,
        WorkflowStepKind::Unknown => Lucide::CircleDot,
    }
}

/// 14px, beside a line of `text_sm`.
fn icon((mark, tone): (Mark, Tone), cx: &App) -> AnyElement {
    let color = tone.color(cx);
    match mark {
        Mark::Working => Spinner::new().small().color(color).into_any_element(),
        Mark::Icon(icon) => Icon::new(icon)
            .size_3p5()
            .flex_none()
            .text_color(color)
            .into_any_element(),
    }
}
