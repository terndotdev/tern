//! The library: the workflows there are to start runs from, tern's own and the
//! definitions that people and agents keep as files on the server, and what a
//! person reads of one before they approve it.
//!
//! The list and the open workflow stand side by side, or in each other's place
//! without room for both, as the runs do.

use std::rc::Rc;

use gpui_kit::component::button::Button;
use gpui_kit::component::*;
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;
use tern_protocol::workflow::WorkflowDefinition;
use tern_scheduled::workflows::layout::Flow;
use tern_scheduled::workflows::state::library::{
    Browsing, DefinitionState, Entry, Library, OpenEntry,
};
use tern_scheduled::workflows::state::{Standing, Workflows};
use tern_ui::look::{self, Lucide};
use tern_ui::room::in_room;

use super::rows::{Move, Place, Rows};
use super::stops::Stops;
use super::{Go, Host, LIST_WIDTH, NARROW, flow, list, marks, names};
use text::t;

mod detail;
mod text;

/// The library in the page, under its header.
pub(super) struct LibraryPane {
    app: Rc<dyn Host>,
    /// The page's, where the keys go when a row goes that had them.
    focus: FocusHandle,
    entries: Rows<String>,
    steps: Rows<String>,
    /// The open workflow's buttons.
    stops: Rc<Stops>,
    /// The workflow that was last drawn.
    shown: Option<String>,
    /// Whether all that the open definition says shows, as its file has it.
    whole: bool,
    /// Where the pane is drawn. Empty before the first frame.
    bounds: Bounds<Pixels>,
    /// Where the open workflow is drawn, below the way back to the list.
    view: Bounds<Pixels>,
}

impl EventEmitter<Go> for LibraryPane {}

impl LibraryPane {
    pub(super) fn new(app: Rc<dyn Host>, focus: FocusHandle, cx: &Context<Self>) -> Self {
        Self {
            app,
            focus,
            entries: Rows::default(),
            steps: Rows::default(),
            stops: Stops::new(cx.entity_id()),
            shown: None,
            whole: false,
            bounds: Bounds::default(),
            view: Bounds::default(),
        }
    }

    fn is_narrow(&self) -> bool {
        !self.bounds.is_empty() && self.bounds.size.width < px(NARROW)
    }

    /// Up, down, Home and End move among the rows that have focus, those of the
    /// list otherwise, and the arrows go along the lines of the flow. With focus
    /// on a button of the open workflow, they scroll it instead.
    pub(super) fn key_down(&mut self, key: &str, window: &mut Window, cx: &mut Context<Self>) {
        let app = self.app.clone();
        let Some(library) = app.workflows(cx).and_then(Workflows::library) else {
            return;
        };
        if self.stops.focused(window, cx).is_some() {
            if let Some(to) = Move::of(key) {
                to.scroll(&self.steps.scroll);
                cx.stop_propagation();
                cx.notify();
            }
            return;
        }
        let open = library.open();
        let on_list = !self.steps.has_focus(window) && (open.is_none() || !self.is_narrow());
        let step = open.and_then(OpenEntry::step).map(str::to_owned);
        match Move::of(key) {
            Some(to) if on_list => {
                let open = open.map(|open| open.workflow().to_owned());
                self.entries.go(to, open.as_ref(), window, cx);
            }
            Some(to) => self.steps.go(to, step.as_ref(), window, cx),
            None if on_list => return,
            None => {
                let from = self.steps.focused_key(window).or(step.as_ref());
                let plan = open.and_then(OpenEntry::plan);
                let Some(step) = plan.zip(from).and_then(|(plan, from)| {
                    flow::beside(&Flow::of_plan(plan, &flow::METRICS), from, key)
                }) else {
                    return;
                };
                self.steps.focus(&step, window, cx);
            }
        }
        cx.stop_propagation();
        cx.notify();
    }

    /// Whether going back leads from the open workflow to the list, which it
    /// took the place of.
    pub(super) fn covers_list(&self, cx: &App) -> bool {
        let library = self.app.workflows(cx).and_then(Workflows::library);
        self.is_narrow() && library.is_some_and(|library| library.open().is_some())
    }

    fn render_panes(
        &mut self,
        room: Bounds<Pixels>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Div {
        self.bounds = room;
        let app = self.app.clone();
        let panes = h_flex().size_full().items_stretch();
        let Some((workflows, library)) = app
            .workflows(cx)
            .and_then(|workflows| Some((workflows, workflows.library()?)))
        else {
            return panes;
        };
        let narrow = self.is_narrow();
        let open = library.open();
        let panes = if narrow && open.is_some() {
            panes.child(self.render_open(true, cx))
        } else {
            let list = self.render_list(workflows, library, narrow, window, cx);
            let border = cx.theme().border;
            panes
                .child(
                    v_flex()
                        .h_full()
                        .min_w_0()
                        .map(|pane| match narrow {
                            true => pane.flex_1(),
                            false => pane
                                .flex_none()
                                .w(px(LIST_WIDTH))
                                .border_r_1()
                                .border_color(border),
                        })
                        .child(list),
                )
                .children((!narrow).then(|| {
                    match open {
                        Some(_) => self.render_open(false, cx),
                        None => look::empty_state(Lucide::Workflow, t(cx).pick, None, cx)
                            .flex_1()
                            .into_any_element(),
                    }
                }))
        };
        v_flex()
            .size_full()
            .children(self.render_notice(library, cx))
            .child(div().flex_1().min_h_0().w_full().child(panes))
    }

    /// A line over workflows that may have changed since, which says why they
    /// are not up to date, or over some that wait for the server's switch.
    fn render_notice(&self, library: &Library, cx: &App) -> Option<Div> {
        let text = t(cx);
        let theme = cx.theme();
        let line = list::notice_line(cx);
        if !library.is_stale() {
            let off = library.has_definitions() && !self.app.is_on(cx);
            return off.then(|| {
                line.child(div().min_w_0().child(text.off))
                    .child(list::open_setting(&self.app, cx).xsmall())
            });
        }
        let warning = |message: String| {
            line.bg(theme.warning.opacity(0.08))
                .child(div().min_w_0().child(message))
        };
        Some(match library.standing() {
            Standing::Failed(failure) => {
                let reason = super::text::t(cx).failure(failure);
                warning((text.stale_unread)(&reason)).child(self.reload_button(cx))
            }
            Standing::Disconnected => warning(text.stale.into()),
            _ => list::notice_line(cx)
                .text_color(theme.muted_foreground)
                .child(look::Spinner::new().small())
                .child(text.updating),
        })
    }

    fn reload_button(&self, cx: &App) -> Button {
        let ask = |app: &dyn Host, cx: &mut App| app.follow_definitions(cx);
        list::try_again("workflow-library-reload", &self.app, ask, cx)
    }

    fn render_list(
        &mut self,
        workflows: &Workflows,
        library: &Library,
        narrow: bool,
        window: &Window,
        cx: &Context<Self>,
    ) -> AnyElement {
        let text = t(cx);
        let entries = workflows.entries();
        // The definitions and the built-in workflows come apart, and either
        // shows without the other.
        let missing = match library.standing() {
            _ if library.has_definitions() => None,
            Standing::Disconnected => Some((
                super::text::t(cx).offline,
                text.offline_hint.to_owned(),
                None,
            )),
            Standing::Failed(failure) => Some((
                text.unread,
                super::text::t(cx).failure(failure),
                Some(self.reload_button(cx)),
            )),
            _ => return list::skeleton(text.loading, cx).into_any_element(),
        };
        if let Some((title, hint, next)) = missing {
            return look::empty_state(Lucide::Workflow, title, Some(hint.into()), cx)
                .debug_selector(|| "workflow-library-state".into())
                .children(next)
                .into_any_element();
        }
        let open = library.open().map(|open| open.workflow().to_owned());
        let keys = entries.iter().map(|entry| entry.workflow().to_owned());
        let count = library.definitions().len();
        // The headings, and what there is to say without definitions.
        let place = Place::Groups {
            before: 1,
            first: count,
            between: if count == 0 { 2 } else { 1 },
        };
        let mut focuses = self
            .entries
            .draw(keys.collect(), place, open.as_ref(), window, cx)
            .into_iter();
        let (mut yours, mut built_in) = (Vec::new(), Vec::new());
        for entry in &entries {
            let focus = focuses.next().unwrap_or_else(|| cx.focus_handle());
            let picked = open.as_deref() == Some(entry.workflow());
            let row = self.render_row(entry, picked, focus, narrow, cx);
            match entry {
                Entry::Definition(_) => yours.push(row),
                Entry::BuiltIn(_) => built_in.push(row),
            }
        }
        let theme = cx.theme();
        let group = |title: &'static str| {
            h_flex()
                .h_7()
                .px_2()
                .justify_between()
                .text_xs()
                .font_medium()
                .text_color(theme.muted_foreground)
                .child(title)
        };
        let app = self.app.clone();
        let refresh = look::row_icon_button(
            "workflow-library-refresh",
            Icon::new(Lucide::RefreshCw),
            text.refresh,
        )
        .debug_selector(|| "workflow-library-refresh".into())
        .accessibility_label(text.refresh)
        .disabled(library.standing() != &Standing::Loaded)
        .on_click(move |_, _, cx| app.follow_definitions(cx));
        let none = yours.is_empty().then(|| {
            div()
                .px_2()
                .pb_2()
                .text_xs()
                .text_color(theme.muted_foreground)
                .child(look::with_code(text.none, cx))
        });
        div()
            .id("workflow-library")
            .debug_selector(|| "workflow-library".into())
            .role(Role::List)
            .size_full()
            .overflow_y_scroll()
            .track_scroll(&self.entries.scroll)
            .p_2()
            // Each is a child of the scrolled element, as `place` says.
            .child(group(text.yours).child(refresh))
            .children(yours)
            .children(none)
            .when(!built_in.is_empty(), |list| {
                list.child(group(text.built_in).mt_2()).children(built_in)
            })
            .into_any_element()
    }

    /// A workflow: its title, then where it stands and its name, or what one of
    /// tern's own comes to.
    fn render_row(
        &self,
        entry: &Entry,
        picked: bool,
        focus: FocusHandle,
        narrow: bool,
        cx: &Context<Self>,
    ) -> AnyElement {
        let text = t(cx);
        let theme = cx.theme();
        let title = title(entry, cx);
        let (icon, word, said) = match entry {
            Entry::Definition(definition) => {
                let state = DefinitionState::of(definition);
                let word = (text.state)(state);
                let word_color = marks::definition_color(state, cx);
                let icon = marks::definition_icon(state, cx);
                // One without a title goes by its name above.
                let name = Some(&definition.name).filter(|name| **name != title);
                let name = name.cloned().unwrap_or_default();
                (icon, Some((word, word_color)), name)
            }
            Entry::BuiltIn(template) => {
                let icon = Icon::new(Lucide::Workflow)
                    .size_3p5()
                    .flex_none()
                    .text_color(theme.muted_foreground);
                let about = names(&template.name, cx).about().unwrap_or_default();
                (icon.into_any_element(), None, about.to_owned())
            }
        };
        let label = match word {
            Some((word, _)) => format!("{title}. {word}. {said}"),
            None => format!("{title}. {said}"),
        };
        let workflow = entry.workflow().to_owned();
        let selector = format!("workflow-entry-{workflow}");
        let ring = theme.ring;
        let row = v_flex()
            .id(SharedString::from(selector.clone()))
            .debug_selector(move || selector)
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
        let (app, page_focus) = (self.app.clone(), self.focus.clone());
        look::picked(row, picked, cx)
            .focus_visible(move |style| style.border_color(ring))
            .child(
                h_flex()
                    .gap_2()
                    .child(icon)
                    .child(div().flex_1().min_w_0().truncate().text_sm().child(title)),
            )
            .child(
                h_flex()
                    .pl(px(list::INDENT))
                    .gap_2()
                    .text_xs()
                    .children(
                        word.map(|(word, color)| div().flex_none().text_color(color).child(word)),
                    )
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .truncate()
                            .text_color(theme.muted_foreground)
                            .child(said),
                    ),
            )
            .on_click(move |_, window, cx| {
                if narrow {
                    // The workflow takes the list's place.
                    page_focus.focus(window, cx);
                }
                app.browse(Browsing::Open(workflow.clone()), cx);
            })
            .into_any_element()
    }

    /// Starts the open workflow at its top when it is another than the one
    /// before.
    fn turn_to(&mut self, workflow: Option<&str>) {
        if self.shown.as_deref() != workflow {
            self.shown = workflow.map(str::to_owned);
            self.whole = false;
            self.steps.scroll.set_offset(Point::default());
        }
    }
}

/// What a workflow is called: as its definition says, or in the user's
/// language when it is tern's own.
fn title(entry: &Entry, cx: &App) -> String {
    match entry {
        Entry::Definition(definition) => definition_title(definition).to_owned(),
        Entry::BuiltIn(template) => names(&template.name, cx).workflow().to_owned(),
    }
}

/// One without a title, as when no run can follow its file, goes by its name.
fn definition_title(definition: &WorkflowDefinition) -> &str {
    let title = definition.title.as_deref();
    title.unwrap_or(&definition.name)
}

impl Render for LibraryPane {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let app = self.app.clone();
        self.stops.start_frame();
        self.stops
            .follow_focus(&self.steps.scroll, self.view, window, cx);
        let library = app.workflows(cx).and_then(Workflows::library);
        self.turn_to(library.and_then(Library::open).map(OpenEntry::workflow));
        let panes = cx.processor(Self::render_panes);
        div().size_full().min_w_0().child(in_room(panes))
    }
}
