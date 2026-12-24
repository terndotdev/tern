//! The part of a form that says when something runs: presets, the kinds of
//! schedule, the fields of the one that is picked, and its next runs. The form
//! of a scheduled task has it, and so does that of a workflow's schedule.

use gpui_kit::component::button::Button;
use gpui_kit::component::input::{Input, InputEvent, InputState};
use gpui_kit::component::*;
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;
use jiff::Timestamp;
use jiff::tz::TimeZone;
use tern_protocol::scheduled_task::Schedule;
use tern_scheduled::schedule::{self as schedules, Draft, Kind, Preset, ScheduleError, Unit};
use tern_ui::look::{self, Lucide};
use tern_ui::text;

use crate::text::t;

/// How many coming runs it lists.
const PREVIEW_RUNS: usize = 3;

/// What the zone is called in a note: its name and abbreviation now.
pub(crate) fn zone_label(zone: &TimeZone, now: Timestamp) -> String {
    let short = schedules::zone_name(zone, now);
    match zone.iana_name() {
        Some(name) if name != short => format!("{name} ({short})"),
        Some(name) => name.to_owned(),
        None => short,
    }
}

/// The user changed the schedule.
pub(crate) struct Changed;

pub(crate) struct ScheduleEditor {
    draft: Draft,
    /// The kinds of schedule to pick from.
    kinds: &'static [Kind],
    time: Entity<InputState>,
    every: Entity<InputState>,
    date: Entity<InputState>,
    date_time: Entity<InputState>,
    /// The server's zone for fixed times.
    zone: Option<TimeZone>,
    _typing: [Subscription; 4],
}

impl EventEmitter<Changed> for ScheduleEditor {}

impl ScheduleEditor {
    /// Edits `schedule`, or a new one for `None`.
    pub(crate) fn new(
        schedule: Option<&Schedule>,
        kinds: &'static [Kind],
        zone: Option<TimeZone>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        let local = TimeZone::system();
        let now = Timestamp::now();
        let mut draft = schedule.map_or_else(
            || Draft::new(now, &local),
            |schedule| Draft::from_schedule(schedule, &local),
        );
        draft.set_once_default(now, &local);
        let mut field = |value: &str, placeholder: &'static str| {
            let value = value.to_owned();
            cx.new(|cx| {
                InputState::new(window, cx)
                    .placeholder(placeholder)
                    .default_value(value)
            })
        };
        let time = field(&draft.time, "09:00");
        let every = field(&draft.every, "15");
        let date = field(&draft.date, "2026-12-03");
        let date_time = field(&draft.date_time, "14:00");
        let typing = [&time, &every, &date, &date_time].map(|input| {
            cx.subscribe(input, |this, _, event: &InputEvent, cx| {
                if let InputEvent::Change = event {
                    this.sync(cx);
                }
            })
        });
        Self {
            draft,
            kinds,
            time,
            every,
            date,
            date_time,
            zone,
            _typing: typing,
        }
    }

    /// The schedule as it is written, or why it cannot be saved.
    pub(crate) fn schedule(&self) -> Result<Schedule, ScheduleError> {
        self.draft.schedule(Timestamp::now(), &TimeZone::system())
    }

    /// Reads the fields into the draft.
    fn sync(&mut self, cx: &mut Context<Self>) {
        let value = |input: &Entity<InputState>, cx: &App| input.read(cx).value().to_string();
        self.draft.time = value(&self.time, cx);
        self.draft.every = value(&self.every, cx);
        self.draft.date = value(&self.date, cx);
        self.draft.date_time = value(&self.date_time, cx);
        self.changed(cx);
    }

    fn change(&mut self, change: impl FnOnce(&mut Draft), cx: &mut Context<Self>) {
        change(&mut self.draft);
        self.changed(cx);
    }

    fn changed(&self, cx: &mut Context<Self>) {
        cx.emit(Changed);
        cx.notify();
    }

    fn apply(&mut self, preset: Preset, window: &mut Window, cx: &mut Context<Self>) {
        self.draft.apply(preset, &TimeZone::system());
        let (time, every) = (self.draft.time.clone(), self.draft.every.clone());
        self.time
            .update(cx, |input, cx| input.set_value(time, window, cx));
        self.every
            .update(cx, |input, cx| input.set_value(every, window, cx));
        self.changed(cx);
    }
}

impl Render for ScheduleEditor {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let st = t(cx);
        let locale = text::locale(cx);
        let theme = cx.theme();
        let local = TimeZone::system();
        let now = Timestamp::now();
        let editor = cx.weak_entity();
        let presets = h_flex()
            .flex_wrap()
            .gap_1p5()
            .children(Preset::ALL.map(|preset| {
                let editor = editor.clone();
                let words = schedules::describe(&preset.schedule(), None, &local, now, locale);
                Button::new(SharedString::from(format!("preset-{preset:?}")))
                    .outline()
                    .xsmall()
                    .label(words)
                    .on_click(move |_, window, cx| {
                        let _ = editor.update(cx, |editor, cx| editor.apply(preset, window, cx));
                    })
            }));
        let editor = cx.weak_entity();
        let kinds = [
            (Kind::Fixed, st.kind_fixed),
            (Kind::Once, st.kind_once),
            (Kind::Interval, st.kind_interval),
        ];
        let offered = kinds
            .into_iter()
            .filter(|(kind, _)| self.kinds.contains(kind));
        let kinds = segmented(
            "task-kind",
            offered.collect(),
            self.draft.kind,
            move |kind, cx| {
                let _ = editor.update(cx, |editor, cx| {
                    editor.change(|draft| draft.kind = kind, cx)
                });
            },
            cx,
        );
        let field = |label: &'static str, control: AnyElement| {
            h_flex()
                .gap_2()
                .child(
                    div()
                        .w(px(52.))
                        .flex_none()
                        .text_xs()
                        .text_color(theme.muted_foreground)
                        .child(label),
                )
                .child(control)
        };
        let small = |input: &Entity<InputState>, width: f32| {
            div()
                .w(px(width))
                .child(Input::new(input).small())
                .into_any_element()
        };
        let fields = match self.draft.kind {
            Kind::Fixed => {
                let editor = cx.weak_entity();
                // Monday first, as a week reads.
                let days = h_flex()
                    .gap_1()
                    .children([1u8, 2, 3, 4, 5, 6, 0].map(|day| {
                        let on = self.draft.weekdays.contains(&day);
                        let editor = editor.clone();
                        div()
                            .id(("task-day", usize::from(day)))
                            .flex()
                            .items_center()
                            .justify_center()
                            .size_7()
                            .rounded(theme.radius)
                            .border_1()
                            .text_xs()
                            .cursor_pointer()
                            .map(|this| {
                                if on {
                                    this.bg(theme.accent)
                                        .border_color(theme.ring.opacity(0.4))
                                        .font_medium()
                                        .text_color(theme.accent_foreground)
                                } else {
                                    this.border_color(theme.border)
                                        .text_color(theme.muted_foreground)
                                        .hover(|this| this.text_color(theme.foreground))
                                }
                            })
                            .on_click(move |_, _, cx| {
                                let turn = |draft: &mut Draft| {
                                    if !draft.weekdays.remove(&day) {
                                        draft.weekdays.insert(day);
                                    }
                                };
                                let _ = editor.update(cx, |editor, cx| editor.change(turn, cx));
                            })
                            .child(schedules::weekday_name(day, locale))
                    }));
                v_flex()
                    .gap_2()
                    .child(field(st.time, small(&self.time, 96.)))
                    .child(field(st.days, days.into_any_element()))
            }
            Kind::Once => v_flex()
                .gap_2()
                .child(field(st.date, small(&self.date, 128.)))
                .child(field(st.time, small(&self.date_time, 96.))),
            Kind::Interval => {
                let editor = cx.weak_entity();
                let units = segmented(
                    "task-unit",
                    vec![(Unit::Minutes, st.minutes), (Unit::Hours, st.hours)],
                    self.draft.unit,
                    move |unit, cx| {
                        let _ = editor.update(cx, |editor, cx| {
                            editor.change(|draft| draft.unit = unit, cx)
                        });
                    },
                    cx,
                );
                v_flex().child(field(
                    st.every,
                    h_flex()
                        .gap_2()
                        .child(small(&self.every, 72.))
                        .child(units)
                        .into_any_element(),
                ))
            }
        };
        // The preview: the schedule in words and its next runs, or why it
        // cannot be saved.
        let zone_for_runs = match self.draft.kind {
            Kind::Fixed => self.zone.clone().unwrap_or_else(|| local.clone()),
            _ => local.clone(),
        };
        let preview = match self.schedule() {
            Ok(schedule) => {
                let words = schedules::describe(&schedule, self.zone.as_ref(), &local, now, locale);
                let runs: Vec<String> =
                    schedules::next_runs(&schedule, &zone_for_runs, now, PREVIEW_RUNS)
                        .iter()
                        .map(|run| {
                            let run = run.timestamp().to_zoned_datetime(local.clone());
                            schedules::run_time(&run, now, locale)
                        })
                        .collect();
                let zone_note = match self.draft.kind {
                    Kind::Fixed => self
                        .zone
                        .as_ref()
                        .map(|zone| (st.server_zone)(&zone_label(zone, now))),
                    Kind::Once => Some((st.local_zone)(&zone_label(&local, now))),
                    Kind::Interval => None,
                };
                v_flex()
                    .gap_1()
                    .child(div().text_sm().font_medium().child(words))
                    .when(!runs.is_empty(), |this| {
                        this.child(
                            div()
                                .text_xs()
                                .text_color(theme.muted_foreground)
                                .child(st.next_runs),
                        )
                        .children(runs.into_iter().map(|run| {
                            h_flex()
                                .gap_1p5()
                                .text_xs()
                                .child(
                                    Icon::new(Lucide::CalendarClock)
                                        .size_3()
                                        .text_color(theme.muted_foreground),
                                )
                                .child(run)
                        }))
                    })
                    .children(zone_note.map(|note| {
                        div()
                            .text_xs()
                            .text_color(theme.muted_foreground)
                            .child(note)
                    }))
            }
            Err(error) => v_flex().child(
                div()
                    .text_xs()
                    .text_color(theme.danger)
                    .child(error.message(locale)),
            ),
        };
        v_flex()
            .gap_3()
            .child(presets)
            .child(kinds)
            .child(fields)
            .child(
                div()
                    .px_3()
                    .py_2p5()
                    .rounded(px(look::RADIUS_LG))
                    .bg(look::code_surface(cx))
                    .border_1()
                    .border_color(theme.border)
                    .child(preview),
            )
    }
}

/// A segmented control of a few `options`, the chosen one filled, as the
/// settings draw one.
pub(crate) fn segmented<T: Clone + PartialEq + 'static>(
    id: &'static str,
    options: Vec<(T, &'static str)>,
    current: T,
    choose: impl Fn(T, &mut App) + Clone + 'static,
    cx: &App,
) -> AnyElement {
    let theme = cx.theme();
    // Only as wide as its choices, wherever it sits.
    h_flex()
        .child(
            h_flex()
                .p_0p5()
                .gap_0p5()
                .rounded(theme.radius)
                .border_1()
                .border_color(theme.border)
                .bg(theme.background.opacity(0.5))
                .children(
                    options
                        .into_iter()
                        .enumerate()
                        .map(|(index, (value, label))| {
                            let chosen = value == current;
                            let choose = choose.clone();
                            div()
                                .id((id, index))
                                .px_2p5()
                                .py_0p5()
                                .rounded_sm()
                                .text_xs()
                                .cursor_pointer()
                                .map(|this| {
                                    if chosen {
                                        this.bg(theme.accent)
                                            .font_medium()
                                            .text_color(theme.accent_foreground)
                                    } else {
                                        this.text_color(theme.muted_foreground)
                                            .hover(|this| this.text_color(theme.foreground))
                                    }
                                })
                                .on_click(move |_, _, cx| {
                                    if !chosen {
                                        choose(value.clone(), cx);
                                    }
                                })
                                .child(label)
                        }),
                ),
        )
        .into_any_element()
}
