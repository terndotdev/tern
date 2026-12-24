//! The list of runs, its filters, and what stands in its place while there
//! are none to show.

use std::rc::Rc;

use gpui_kit::component::button::{Button, ButtonVariants as _};
use gpui_kit::component::*;
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;
use tern_scheduled::workflows::older::Older;
use tern_scheduled::workflows::state::{Standing, Workflows};
use tern_scheduled::workflows::{Filter, Listed};
use tern_ui::look::{self, Lucide, SkeletonShape::*};

use super::rows::Place;
use super::text::t;
use super::{Host, LIST_WIDTH, WorkflowsPage, marks, names, tabs, workflow_title};

const FILTERS: [Filter; 3] = [Filter::NeedsYou, Filter::Running, Filter::All];

/// How far a row's second line starts in, under its title: the icon and the
/// gap after it.
pub(super) const INDENT: f32 = 22.;

/// The filter an arrow leads to from `filter`.
pub(super) fn beside(filter: Filter, key: &str) -> Option<Filter> {
    let at = FILTERS.iter().position(|each| *each == filter)?;
    match key {
        "left" => FILTERS.get(at.checked_sub(1)?),
        "right" => FILTERS.get(at + 1),
        _ => None,
    }
    .copied()
}

/// What to say instead of the runs. `None` when there are some.
pub(super) fn state(
    workflows: &Workflows,
    app: &Rc<dyn Host>,
    cx: &Context<WorkflowsPage>,
) -> Option<AnyElement> {
    if !workflows.list(Filter::All).is_empty() {
        return None;
    }
    let text = t(cx);
    let (title, hint) = match workflows.standing() {
        Standing::Loading => return Some(skeleton(text.loading, cx).into_any_element()),
        Standing::Unsupported => (text.unsupported, text.unsupported_hint.into()),
        Standing::Disconnected => (text.offline, text.offline_hint.into()),
        Standing::Failed(failure) => (text.unread, text.failure(failure)),
        Standing::Loaded if !app.is_on(cx) => (text.off, text.off_hint.into()),
        Standing::Loaded if workflows.templates().is_empty() => {
            (text.no_templates, text.no_runs_hint.into())
        }
        Standing::Loaded => (text.no_runs, text.no_runs_hint.into()),
    };
    let next = match workflows.standing() {
        Standing::Failed(_) => Some(try_again(
            "workflows-reload",
            app,
            |app, cx| app.reload(cx),
            cx,
        )),
        Standing::Loaded if !app.is_on(cx) => Some(open_setting(app, cx)),
        _ => None,
    };
    Some(
        look::empty_state(Lucide::Workflow, title, Some(hint.into()), cx)
            .debug_selector(|| "workflows-state".into())
            .children(next)
            .into_any_element(),
    )
}

/// A button to the switch that turns workflows on.
fn open_setting(app: &Rc<dyn Host>, cx: &App) -> Button {
    let app = app.clone();
    Button::new("workflows-setting")
        .debug_selector(|| "workflows-setting".into())
        .outline()
        .small()
        .label(t(cx).open_setting)
        .on_click(move |_, window, cx| app.open_setting(window, cx))
}

/// A button that asks the server again.
pub(super) fn try_again(
    id: &'static str,
    app: &Rc<dyn Host>,
    ask: impl Fn(&dyn Host, &mut App) + 'static,
    cx: &App,
) -> Button {
    let app = app.clone();
    Button::new(id)
        .debug_selector(move || id.into())
        .outline()
        .small()
        .label(t(cx).try_again)
        .on_click(move |_, _, cx| ask(&*app, cx))
}

/// Stands for the rows of a list while they load.
pub(super) fn skeleton(label: &'static str, cx: &App) -> Stateful<Div> {
    v_flex()
        .id("workflows-loading")
        .role(Role::ProgressIndicator)
        .aria_label(label)
        .w_full()
        .max_w(px(LIST_WIDTH))
        .p_3()
        .gap_4()
        .children([0.62, 0.48, 0.7].map(|width| {
            h_flex()
                .items_start()
                .gap_2()
                .child(look::skeleton(Pill, cx).size_3p5().flex_none())
                .child(
                    v_flex()
                        .flex_1()
                        .gap_2()
                        .child(look::skeleton(Line, cx).w(relative(width)).h_3())
                        .child(look::skeleton(Line, cx).w(relative(0.4)).h_2()),
                )
        }))
}

/// A line over the page's lists.
pub(super) fn notice_line(cx: &App) -> Div {
    h_flex()
        .debug_selector(|| "workflows-notice".into())
        .flex_none()
        .w_full()
        .min_h(px(36.))
        .px_3()
        .py_1()
        .gap_2()
        .border_b_1()
        .border_color(cx.theme().border)
        .text_xs()
}

/// What a list that the server sends whole says when it did not.
pub(super) struct Words {
    pub loading: &'static str,
    pub offline_hint: &'static str,
    pub unread: &'static str,
    /// Over those from before.
    pub stale: &'static str,
    pub updating: &'static str,
    pub stale_unread: fn(&str) -> String,
}

impl Words {
    /// What stands in the place of a list that never came, with the button that
    /// asks `again`.
    pub(super) fn missing(
        &self,
        standing: &Standing,
        icon: Lucide,
        again: Button,
        cx: &App,
    ) -> AnyElement {
        let page = t(cx);
        let (title, hint, next) = match standing {
            Standing::Disconnected => (page.offline, self.offline_hint.to_owned(), None),
            Standing::Failed(failure) => (self.unread, page.failure(failure), Some(again)),
            _ => return skeleton(self.loading, cx).into_any_element(),
        };
        look::empty_state(icon, title, Some(hint.into()), cx)
            .debug_selector(|| "workflows-list-state".into())
            .children(next)
            .into_any_element()
    }

    /// The line over a list that may have changed since, which says why it is
    /// not up to date.
    pub(super) fn outdated(&self, standing: &Standing, again: Button, cx: &App) -> Div {
        let theme = cx.theme();
        let line = notice_line(cx);
        let warning = |line: Div, message: String| {
            line.bg(theme.warning.opacity(0.08))
                .child(div().min_w_0().child(message))
        };
        match standing {
            Standing::Failed(failure) => {
                let reason = t(cx).failure(failure);
                warning(line, (self.stale_unread)(&reason)).child(again)
            }
            Standing::Disconnected => warning(line, self.stale.into()),
            _ => line
                .text_color(theme.muted_foreground)
                .child(look::Spinner::new().small())
                .child(self.updating),
        }
    }
}

/// The line over what does not start while workflows are off, as `why` says,
/// with the way to their switch.
pub(super) fn off(why: &'static str, app: &Rc<dyn Host>, cx: &App) -> Div {
    notice_line(cx)
        .child(div().min_w_0().child(why))
        .child(open_setting(app, cx).xsmall())
}

/// A line over runs that may have changed since, which says why they are not
/// up to date, or over runs that wait for the server's switch.
pub(super) fn notice(
    workflows: &Workflows,
    app: &Rc<dyn Host>,
    cx: &Context<WorkflowsPage>,
) -> Option<AnyElement> {
    let waits = !app.is_on(cx) && !workflows.list(Filter::All).is_empty();
    if !workflows.is_stale() && !waits {
        return None;
    }
    let text = t(cx);
    let theme = cx.theme();
    let line = notice_line(cx);
    let warning = |line: Div, message: String| {
        line.bg(theme.warning.opacity(0.08))
            .child(div().min_w_0().child(message))
    };
    Some(match workflows.standing() {
        Standing::Failed(failure) => warning(line, (text.stale_unread)(&text.failure(failure)))
            .child(try_again(
                "workflows-reload",
                app,
                |app, cx| app.reload(cx),
                cx,
            ))
            .into_any_element(),
        Standing::Disconnected => warning(line, text.stale.into()).into_any_element(),
        _ if workflows.is_stale() => line
            .text_color(theme.muted_foreground)
            .child(look::Spinner::new().small())
            .child(text.updating)
            .into_any_element(),
        _ => off(text.off_runs, app, cx).into_any_element(),
    })
}

impl WorkflowsPage {
    pub(super) fn render_list(
        &mut self,
        workflows: &Workflows,
        narrow: bool,
        window: &Window,
        cx: &Context<Self>,
    ) -> AnyElement {
        let filter = self.filter.unwrap_or(Filter::All);
        let runs = workflows.list(filter);
        let open = workflows.open_run().map(|open| open.id());
        let keys = runs
            .iter()
            .map(|listed| listed.run.run_id.clone())
            .collect();
        let focuses = self.runs.draw(keys, Place::After(0), open, window, cx);
        let rows: Vec<AnyElement> = runs
            .iter()
            .zip(focuses)
            .map(|(listed, focus)| {
                let picked = open == Some(&listed.run.run_id);
                self.render_row(workflows, listed, picked, focus, narrow, cx)
            })
            .collect();
        let older = (filter == Filter::All && *workflows.standing() == Standing::Loaded)
            .then(|| self.render_older(workflows.older(), cx))
            .flatten();
        let nothing = runs.is_empty().then(|| {
            div()
                .py_8()
                .text_xs()
                .text_center()
                .text_color(cx.theme().muted_foreground)
                .child((t(cx).nothing)(filter))
        });
        v_flex()
            .size_full()
            .child(self.render_filters(filter, cx))
            .child(
                div()
                    .id("workflow-runs")
                    .role(Role::List)
                    .flex_1()
                    .min_h_0()
                    .overflow_y_scroll()
                    .track_scroll(&self.runs.scroll)
                    .px_2()
                    .pb_2()
                    .children(rows)
                    .children(nothing)
                    .children(older),
            )
            .into_any_element()
    }

    /// Upstream's tabs over the list.
    fn render_filters(&self, current: Filter, cx: &Context<Self>) -> impl IntoElement {
        let text = t(cx);
        let tab = |filter| {
            (
                filter,
                (text.filter)(filter),
                format!("workflow-filter-{filter:?}"),
            )
        };
        let page = cx.entity();
        let tabs = tabs::tabs(
            "workflow-filters",
            text.filters,
            FILTERS.map(tab),
            current,
            true,
            move |filter, _, cx| page.update(cx, |page, cx| page.show(filter, cx)),
            cx,
        );
        div().flex_none().p_2().child(tabs.w_full())
    }

    /// A run: its title and last update, then its state, what it is at and the
    /// questions that wait, and what it is about.
    fn render_row(
        &self,
        workflows: &Workflows,
        listed: &Listed,
        picked: bool,
        focus: FocusHandle,
        narrow: bool,
        cx: &Context<Self>,
    ) -> AnyElement {
        let text = t(cx);
        let theme = cx.theme();
        let run = listed.run;
        let names = names(&run.workflow, cx);
        let state = listed.state();
        let word = (text.state)(state);
        let at = match run.current_steps.is_empty() {
            // Once it ended it says why, in as many lines as it takes.
            true => {
                let detail = run.detail.as_deref().map(|detail| names.detail(detail));
                let first = detail.as_deref().and_then(|detail| detail.lines().next());
                first.unwrap_or_default().to_owned()
            }
            false => names.steps(run.current_steps.iter().map(String::as_str)),
        };
        let waiting = listed.questions.len();
        let waiting = (waiting > 0).then(|| (text.questions_waiting)(waiting));
        let label = format!(
            "{}. {word}. {}",
            names.title(run),
            waiting.as_deref().unwrap_or(&at)
        );
        let about = |icon: Lucide, name: &str| {
            h_flex()
                .min_w_0()
                .gap_1()
                .child(Icon::new(icon).size_3().flex_none())
                .child(div().min_w_0().truncate().child(name.to_owned()))
        };
        let subject = run.subject.as_ref().map(|subject| subject.title.as_str());
        let row = v_flex()
            .id(SharedString::from(format!("workflow-run-{}", run.run_id)))
            .debug_selector(|| format!("workflow-run-{}", run.run_id))
            .track_focus(&focus)
            .role(Role::ListItem)
            .aria_label(label)
            .aria_selected(picked)
            .w_full()
            .px(px(7.))
            .py(px(7.))
            .mb_0p5()
            .gap_1()
            .cursor_pointer();
        let ring = theme.ring;
        let (app, id) = (self.app.clone(), run.run_id.clone());
        let page_focus = self.focus.clone();
        look::picked(row, picked, cx)
            .focus_visible(move |style| style.border_color(ring))
            .child(
                h_flex()
                    .gap_2()
                    .child(marks::run_icon(state, cx))
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .truncate()
                            .text_sm()
                            .child(names.title(run).to_owned()),
                    )
                    .children(text.ago(&run.updated_at).map(|ago| {
                        div()
                            .flex_none()
                            .text_xs()
                            .text_color(theme.muted_foreground)
                            .child(ago)
                    })),
            )
            .child(
                h_flex()
                    .pl(px(INDENT))
                    .gap_2()
                    .text_xs()
                    .child(
                        div()
                            .flex_none()
                            .text_color(marks::run_color(state, cx))
                            .child(word),
                    )
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .truncate()
                            .text_color(theme.muted_foreground)
                            .child(at),
                    )
                    .children(
                        waiting.map(|waiting| {
                            div().flex_none().text_color(theme.warning).child(waiting)
                        }),
                    ),
            )
            .child(
                h_flex()
                    .pl(px(INDENT))
                    .gap_3()
                    .text_xs()
                    .text_color(theme.muted_foreground)
                    .when_some(subject.filter(|title| !title.is_empty()), |line, title| {
                        line.child(about(Lucide::FolderOpen, title))
                    })
                    .child(about(
                        Lucide::Workflow,
                        workflow_title(workflows, &run.workflow, cx),
                    )),
            )
            .on_click(move |_, window, cx| {
                if narrow {
                    // The run takes the list's place.
                    page_focus.focus(window, cx);
                }
                app.open_run(Some(id.clone()), cx);
            })
            .into_any_element()
    }

    /// The end of the whole list while the server has older runs: a button,
    /// the spinner in its place, or why they did not come.
    fn render_older(&self, older: &Older, cx: &App) -> Option<AnyElement> {
        if !older.has_more() {
            return None;
        }
        let text = t(cx);
        let failure = older
            .failure()
            .map(|failure| (text.more_unread)(&text.failure(failure)));
        let app = self.app.clone();
        let footer = h_flex().id("workflows-older").h_6().justify_center();
        let footer = match older.is_loading() {
            true => footer
                .role(Role::ProgressIndicator)
                .aria_label(text.loading_more)
                .text_color(cx.theme().muted_foreground)
                .child(look::Spinner::new().small()),
            false => footer.child(
                Button::new("workflows-load-older")
                    .ghost()
                    .small()
                    .label(match failure {
                        Some(_) => text.try_again,
                        None => text.load_more,
                    })
                    .on_click(move |_, _, cx| app.load_older(cx)),
            ),
        };
        Some(
            v_flex()
                .debug_selector(|| "workflows-older".into())
                .w_full()
                .py_3()
                .gap_2()
                .items_center()
                .children(failure.map(|failure| {
                    div()
                        .px_2()
                        .text_xs()
                        .text_center()
                        .text_color(cx.theme().danger)
                        .child(failure)
                }))
                .child(footer)
                .into_any_element(),
        )
    }
}
