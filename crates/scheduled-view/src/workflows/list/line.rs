//! The lines of the list, drawn as the thread list draws its projects, its
//! threads and its shelves.

use gpui_kit::component::menu::ContextMenuExt as _;
use tern_protocol::ids::WorkflowRunId;
use tern_protocol::workflow::WorkflowThread;
use tern_scheduled::workflows::sidebar::SidebarRun;
use tern_ui::live_tooltip::LiveTooltip as _;
use tern_ui::one_line::one_line;

use super::super::{edits, marks, names, workflow_title};
use super::*;

/// How far in a row's text starts, and one's in a project, where the project's
/// name does. Both count the row's border.
const INSET: f32 = 10.;
const IN_PROJECT: f32 = 36.;

/// How high each line of a row is, whatever the text size, as in a thread's.
const LINE: f32 = 20.;

/// The line over what goes on in a project, over the schedules or over what
/// ended.
pub(in super::super) struct Heading {
    pub fold: Fold,
    pub open: bool,
    /// Whether it stays open, as while the user searches.
    pub held: bool,
    pub name: SharedString,
    /// The mark of a project.
    pub badge: Option<AnyElement>,
    /// How much is in it, once that is known.
    pub count: Option<String>,
    /// The button that adds to it.
    pub action: Option<AnyElement>,
}

impl Heading {
    pub(super) fn render(self, app: &Rc<dyn Host>, focus: &FocusHandle, cx: &App) -> AnyElement {
        let theme = cx.theme();
        let (muted, ring) = (theme.muted_foreground, theme.ring);
        let hover = theme.sidebar_accent.opacity(0.5);
        let is_project = matches!(self.fold, Fold::Project(_) | Fold::NoProject);
        let part = match &self.fold {
            Fold::Project(key) => format!("project-{key}"),
            Fold::Schedules => "schedules".into(),
            Fold::Ended => "ended".into(),
            _ => "elsewhere".into(),
        };
        let id = SharedString::from(format!("workflow-fold-{part}"));
        let (selector, group) = (id.to_string(), id.clone());
        let label = match &self.count {
            Some(count) => format!("{}. {count}", self.name),
            None => self.name.to_string(),
        };
        let (app, fold, open, held) = (app.clone(), self.fold, self.open, self.held);
        let chevron = Icon::new(match open {
            true => IconName::ChevronDown,
            false => IconName::ChevronRight,
        });
        let row = h_flex()
            .id(id)
            .group(group.clone())
            .debug_selector(move || selector)
            .track_focus(focus)
            .role(Role::Button)
            .aria_label(label)
            .aria_expanded(open)
            .flex_none()
            .w_full()
            // The thread list has its headings 4px down from where they belong,
            // over the room of what is under them.
            .mt_1()
            .mb(px(-4.))
            .border_1()
            .border_color(transparent_black())
            .rounded(px(look::RADIUS_MD))
            .focus_visible(move |style| style.border_color(ring))
            .when(!held, |row| {
                row.cursor_pointer()
                    .on_click(move |_, _, cx| app.fold(fold.clone(), !open, cx))
            });
        let row = match is_project {
            true => row
                .h_8()
                .px(px(INSET - 1.))
                .gap(px(10.))
                .text_sm()
                .font_medium()
                .text_color(theme.sidebar_foreground.opacity(0.9))
                .hover(move |row| row.bg(hover)),
            false => row
                .h(px(26.))
                .px(px(7.))
                .gap_2()
                .text_xs()
                .font_medium()
                .text_color(theme.sidebar_foreground.opacity(0.7)),
        };
        // A press on the button leaves what is under the heading as it is.
        let action = self.action.map(|action| {
            h_flex()
                .id("action")
                .flex_none()
                .on_click(|_, _, cx| cx.stop_propagation())
                .invisible()
                .group_hover(group, |action| action.visible())
                .child(action)
        });
        row.children(self.badge)
            .child(div().flex_1().min_w_0().truncate().child(self.name))
            .children(action)
            .children(self.count.map(|count| {
                div()
                    .flex_none()
                    .text_xs()
                    .font_weight(FontWeight::NORMAL)
                    .text_color(muted)
                    .child(count)
            }))
            .child(chevron.size_3().flex_none().text_color(muted))
            .into_any_element()
    }
}

/// Where a run or a coordinator is in the list.
pub(super) enum Spot {
    /// Under its project, which says which that is.
    Project,
    /// With what is in no project of the thread list.
    Elsewhere,
    /// On a shelf. Its project has a name and a badge if the thread list has it.
    Shelf(Option<(SharedString, AnyElement)>),
}

/// What a row says of a run or of a coordinator.
pub(in super::super) struct Row {
    /// In the page, after what it stands for.
    pub id: String,
    pub icon: AnyElement,
    pub title: String,
    pub pinned: bool,
    pub ago: Option<String>,
    pub state: (&'static str, Hsla),
    /// What it is: the workflow it follows, or how far its workers are.
    pub kind: (Lucide, String),
    /// The project it is in, as it says itself.
    pub project: Option<String>,
    /// What else there is to know, which its tooltip has.
    pub more: Vec<String>,
}

impl Row {
    /// The title with the state, then what it is and when it last changed, with
    /// the button that `folds` what is under it.
    fn render(
        self,
        spot: Spot,
        (picked, focus): (bool, &FocusHandle),
        folds: Option<Stateful<Div>>,
        cx: &App,
    ) -> Stateful<Div> {
        let theme = cx.theme();
        let (ring, muted) = (theme.ring, theme.muted_foreground);
        let (word, color) = self.state;
        let pinned = self.pinned.then(|| edits::text::t(cx).pinned.to_owned());
        let (icon, kind) = self.kind;
        let left = match spot {
            Spot::Project | Spot::Elsewhere => IN_PROJECT,
            Spot::Shelf(_) => INSET,
        };
        let (project, badge) = match spot {
            Spot::Project => (None, None),
            Spot::Shelf(Some((name, badge))) => (Some(name.to_string()), Some(badge)),
            Spot::Elsewhere | Spot::Shelf(None) => (self.project, None),
        };
        // Whole here, as the row cuts them.
        let mut whole = vec![self.title.clone(), word.to_owned()];
        whole.extend(project.clone());
        whole.extend(self.more);
        let known = whole.iter().cloned();
        let label = known
            .chain([kind.clone()])
            .chain(pinned)
            .collect::<Vec<_>>();
        let named = move |icon: Lucide, name: String| {
            h_flex()
                .min_w_0()
                .gap_1()
                .child(Icon::new(icon).size_3().flex_none())
                .child(div().min_w_0().truncate().child(name))
        };
        // Its badge stands for it, as in the row of a thread that is on a shelf.
        let project =
            badge.or_else(|| Some(named(Lucide::FolderOpen, project?).into_any_element()));
        let selector = self.id.clone();
        let row = v_flex()
            .id(SharedString::from(self.id))
            .debug_selector(move || selector)
            .track_focus(focus)
            .role(Role::ListItem)
            .aria_label(label.join(". "))
            .aria_selected(picked)
            .flex_none()
            .w_full()
            .pl(px(left - 1.))
            .pr(px(INSET - 1.))
            .py(px(7.))
            .gap_0p5()
            .cursor_pointer();
        look::picked(row, picked, cx)
            .focus_visible(move |style| style.border_color(ring))
            .child(
                h_flex()
                    .id("title")
                    .h(px(LINE))
                    .gap_2()
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .truncate()
                            .text_sm()
                            .font_medium()
                            .child(self.title),
                    )
                    .child(
                        h_flex()
                            .flex_none()
                            .gap_1()
                            .text_xs()
                            .text_color(color)
                            .child(self.icon)
                            .child(word),
                    )
                    .live_tooltip_element(move |_, _| {
                        v_flex().gap_0p5().max_w(px(280.)).children(whole.clone())
                    }),
            )
            .child(
                h_flex()
                    .h(px(LINE))
                    .gap_2()
                    .text_xs()
                    .text_color(muted)
                    .children(project)
                    .child(named(icon, kind))
                    .child(div().flex_1())
                    .when(self.pinned, |line| line.child(edits::pin(cx)))
                    .children(self.ago.map(|ago| div().flex_none().child(ago)))
                    .children(folds),
            )
    }
}

/// The row of a run.
fn run_row(workflows: &Workflows, of: &SidebarRun, cx: &App) -> Row {
    let text = t(cx);
    let (listed, state) = (&of.listed, of.state());
    let run = listed.run;
    let names = names(&run.workflow, cx);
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
    let (project, about) = match run.subject.as_ref() {
        Some(subject) if subject.kind == "project" => (Some(subject.title.clone()), None),
        Some(subject) => (None, Some(subject.title.clone())),
        None => (None, None),
    };
    let more = [Some(at), waiting, about].into_iter().flatten();
    Row {
        id: format!("workflow-run-{}", run.run_id),
        icon: marks::small_run_icon(state, cx),
        title: names.title(run).to_owned(),
        pinned: run.pinned_at.is_some(),
        ago: text.ago(&run.updated_at),
        state: ((text.state)(state), marks::run_color(state, cx)),
        kind: (
            Lucide::Workflow,
            workflow_title(workflows, &run.workflow, cx).to_owned(),
        ),
        project: project.filter(|title| !title.is_empty()),
        more: more.filter(|said| !said.is_empty()).collect(),
    }
}

/// The button at the end of a run's row that shows the threads under it or, while
/// these are `open`, hides them, as `fold` does. The run is not pressed with it.
fn fold_button(
    run: &WorkflowRunId,
    open: bool,
    tab_stop: bool,
    fold: impl Fn(&ClickEvent, &mut Window, &mut App) + 'static,
    cx: &App,
) -> Stateful<Div> {
    let text = t(cx);
    let (icon, tip) = match open {
        true => (IconName::ChevronDown, text.hide_threads),
        false => (IconName::ChevronRight, text.show_threads),
    };
    let selector = format!("sidebar-run-threads-{run}");
    let icon = Icon::new(icon).text_color(cx.theme().muted_foreground);
    let button = look::row_icon_button(SharedString::from(selector.clone()), icon, tip)
        .debug_selector(move || selector)
        .aria_expanded(open)
        .tab_stop(tab_stop)
        .on_click(fold);
    div()
        .id("threads")
        .flex_none()
        // Its icon ends where the state over it does.
        .mr(px(-4.))
        .on_click(|_, _, cx| cx.stop_propagation())
        .child(button)
}

impl WorkflowsPage {
    /// The row of `entry`, with the button that hides the threads under it while
    /// they are `unfolded`, or shows them.
    pub(super) fn render_entry(
        &self,
        workflows: &Workflows,
        entry: &Entry<'_>,
        unfolded: Option<bool>,
        spot: Spot,
        (picked, focus): (bool, &FocusHandle),
        cx: &Context<Self>,
    ) -> AnyElement {
        let row = match entry {
            Entry::Run(run) => run_row(workflows, run, cx),
            Entry::Graph(graph) => coordination::row(graph, cx),
        };
        let entry = entry.id();
        let folds = match (&entry, unfolded) {
            (EntryId::Run(run), Some(unfolded)) => {
                let (app, id) = (self.app.clone(), run.clone());
                let fold = move |_: &ClickEvent, _: &mut Window, cx: &mut App| {
                    app.fold(Fold::Run(id.clone()), !unfolded, cx);
                };
                // Tab comes to that of one row, as it does to the row.
                let stop = focus.tab_stop;
                Some(fold_button(run, unfolded, stop, fold, cx))
            }
            _ => None,
        };
        let title = row.title.clone();
        let to = match &entry {
            EntryId::Run(run) => Go::Run(run.clone()),
            EntryId::Graph(coordinator) => Go::Graph(coordinator.clone()),
        };
        let (app, open) = (self.app.clone(), self.opens(to, cx));
        row.render(spot, (picked, focus), folds, cx)
            .on_click(menus::press(&open))
            .context_menu(move |menu, window, cx| match &entry {
                EntryId::Run(run) => menus::of_run(menu, &app, run, &open, window, cx),
                EntryId::Graph(id) => {
                    let of = (id, &*title);
                    menus::of_coordinator(menu, &app, of, &open, window, cx)
                }
            })
            .into_any_element()
    }

    /// The thread of `row`, on a line down from the run whose step works in it:
    /// the step's name and how far the thread is.
    pub(super) fn render_step_thread(
        &self,
        row: &StepThread<'_>,
        in_project: bool,
        (picked, focus): (bool, &FocusHandle),
        cx: &Context<Self>,
    ) -> AnyElement {
        let id = &row.thread.id;
        let workflow = row.thread.workflow_run.as_ref();
        let workflow = workflow.map_or("", |origin| origin.workflow.as_str());
        let step = names(workflow, cx).step(row.step).into_owned();
        let word = (t(cx).step_state)(row.state);
        let thread = WorkflowThread {
            thread_id: id.clone(),
            environment_id: None,
        };
        let page = cx.weak_entity();
        let (app, opened, left) = (self.app.clone(), thread.clone(), page.clone());
        let open: Press = Rc::new(move |_, window, cx| {
            // The page can have gone. It is on nothing else once it is back.
            let _ = left.update(cx, |page, _| page.section = Section::Runs);
            app.open_thread(opened.clone(), window, cx);
        });
        let origin = row.thread.workflow_run.clone();
        let show: Press = Rc::new(move |_, window, cx| {
            // A thread is in the list only for the step it says.
            let Some(origin) = origin.clone() else { return };
            // The page can have gone.
            let _ = page.update(cx, |page, cx| page.open_step(origin, window, cx));
        });
        let presses = [open, show];
        let (app, name) = (self.app.clone(), step.clone());
        let theme = cx.theme();
        let ring = theme.ring;
        let selector = format!("sidebar-step-{id}");
        let element = h_flex()
            .id(SharedString::from(selector.clone()))
            .debug_selector(move || selector)
            .track_focus(focus)
            .role(Role::ListItem)
            .aria_label(format!("{step}. {word}"))
            .aria_selected(picked)
            .w_full()
            .h(px(28.))
            .pl(px(7.))
            .pr(px(INSET - 1.))
            .gap_2()
            .cursor_pointer();
        let element = look::picked(element, picked, cx)
            .focus_visible(move |style| style.border_color(ring))
            .child(marks::step_icon(row.state, cx))
            .child(
                one_line(SharedString::from(format!("sidebar-step-name-{id}")), step)
                    .flex_1()
                    .text_sm(),
            )
            .child(
                div()
                    .flex_none()
                    .text_xs()
                    .text_color(marks::step_color(row.state, cx))
                    .child(word),
            )
            .on_click(menus::press(&presses[0]))
            .context_menu(move |menu, window, cx| {
                menus::of_thread(menu, &app, &thread, &name, &presses, window, cx)
            });
        let left = if in_project { IN_PROJECT } else { INSET };
        div()
            .flex_none()
            .ml(px(left - 1.))
            .pl(px(5.))
            .border_l_1()
            .border_color(theme.sidebar_border)
            .child(element)
            .into_any_element()
    }
}
