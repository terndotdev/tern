//! The library: the workflows there are to start runs from, tern's own and the
//! definitions that people and agents keep as files on the server, and what a
//! person reads of one before they approve it.
//!
//! The list and the open workflow stand side by side, or in each other's place
//! without room for both, as the runs do. So do its steps and what else there is
//! to know of it.

use std::rc::Rc;

use gpui_kit::component::button::Button;
use gpui_kit::component::menu::ContextMenuExt as _;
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

use super::flow::{self, FlowView};
use super::inspector::{Inspector, Panel};
use super::menus::{self, Press};
use super::rows::{Move, Place, Rows};
use super::stops::Stops;
use super::{Go, Host, NARROW, list, marks, names, side_by_side};
use text::t;

pub(super) use detail::{can_delete, confirm_delete, starts};

mod detail;
pub(super) mod text;

/// The library in the page, under its header.
pub(super) struct LibraryPane {
    app: Rc<dyn Host>,
    /// The page's, where the keys go when a row goes that had them.
    focus: FocusHandle,
    entries: Rows<String>,
    steps: Rows<String>,
    /// What of their flow shows.
    pub(super) flow: Rc<FlowView>,
    /// What there is to know beside it, and whether that shows.
    pub(super) inspector: Inspector,
    panel: Rc<Panel>,
    /// The buttons in the inspector, which scrolls to them.
    stops: Rc<Stops>,
    /// The buttons that stay: over the flow, under it, and the inspector's tabs.
    fixed: Rc<Stops>,
    /// The workflow that was last drawn.
    shown: Option<String>,
    /// Whether all that the open definition says shows, as its file has it.
    whole: bool,
    /// Where the pane is drawn. Empty before the first frame.
    bounds: Bounds<Pixels>,
}

impl EventEmitter<Go> for LibraryPane {}

impl LibraryPane {
    pub(super) fn new(
        app: Rc<dyn Host>,
        focus: FocusHandle,
        panel: Rc<Panel>,
        cx: &Context<Self>,
    ) -> Self {
        Self {
            app,
            focus,
            entries: Rows::default(),
            steps: Rows::default(),
            flow: FlowView::new(cx.entity_id()),
            inspector: Inspector::default(),
            panel,
            stops: Stops::new(cx.entity_id()),
            fixed: Stops::new(cx.entity_id()),
            shown: None,
            whole: false,
            bounds: Bounds::default(),
        }
    }

    fn is_narrow(&self) -> bool {
        !self.bounds.is_empty() && self.bounds.size.width < px(NARROW)
    }

    /// Up, down, Home and End move among the rows that have focus, those of the
    /// list otherwise, and the arrows go along the lines of the flow. With focus
    /// on a button of the open workflow, they scroll what is beside the flow
    /// instead.
    pub(super) fn key_down(&mut self, key: &str, window: &mut Window, cx: &mut Context<Self>) {
        let app = self.app.clone();
        let Some(library) = app.workflows(cx).and_then(Workflows::library) else {
            return;
        };
        let held = |stops: &Stops| stops.focused(window, cx).is_some();
        if held(&self.fixed) || held(&self.stops) {
            if let Some(to) = Move::of(key) {
                to.scroll(self.inspector.scroll());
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
                    let flow = Flow::of_plan(plan, &flow::METRICS);
                    flow::beside(&flow, |step| step.name, from, key)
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
        let Some((workflows, library)) = app
            .workflows(cx)
            .and_then(|workflows| Some((workflows, workflows.library()?)))
        else {
            return div();
        };
        let narrow = self.is_narrow();
        let covered = narrow && library.open().is_some();
        let list = (!covered).then(|| self.render_list(workflows, library, narrow, window, cx));
        let open = library.open().map(|_| self.render_open(narrow, cx));
        v_flex()
            .size_full()
            .children(self.render_notice(library, cx))
            .child(side_by_side(
                list,
                open,
                (Lucide::Workflow, t(cx).pick),
                narrow,
                cx,
            ))
    }

    /// A line over workflows that may have changed since, or over some that wait
    /// for the server's switch.
    fn render_notice(&self, library: &Library, cx: &App) -> Option<Div> {
        let text = t(cx);
        if library.is_stale() {
            let again = self.reload_button(cx);
            return Some(text.list.outdated(library.standing(), again, cx));
        }
        let off = library.has_definitions() && !self.app.is_on(cx);
        off.then(|| list::off(text.off, &self.app, cx))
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
        if !library.has_definitions() {
            let again = self.reload_button(cx);
            let words = &text.list;
            return words.missing(library.standing(), Lucide::Workflow, again, cx);
        }
        let open = library.open().map(|open| open.workflow().to_owned());
        let keys = entries.iter().map(|entry| entry.workflow().to_owned());
        let count = library.definitions().len();
        // The headings, and what there is to say without definitions, are among
        // them.
        let headings = |index| match index < count {
            true => 1,
            false if count == 0 => 3,
            false => 2,
        };
        let place = (0..entries.len()).map(|index| index + headings(index));
        let place = Place::At(place.collect());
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
        let open: Press = {
            let workflow = workflow.clone();
            Rc::new(move |_, window, cx| {
                if narrow {
                    // The workflow takes the list's place.
                    page_focus.focus(window, cx);
                }
                app.browse(Browsing::Open(workflow.clone()), cx);
            })
        };
        let (app, pane) = (self.app.clone(), cx.weak_entity());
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
            .on_click(menus::press(&open))
            .context_menu(move |menu, _, cx| {
                menus::of_workflow(menu, &app, &workflow, &open, &pane, cx)
            })
            .into_any_element()
    }

    /// Starts the open workflow at its top when it is another than the one
    /// before.
    fn turn_to(&mut self, workflow: Option<&str>) {
        if self.shown.as_deref() != workflow {
            self.shown = workflow.map(str::to_owned);
            self.whole = false;
            self.inspector.open();
            self.flow.turn();
        }
    }
}

/// What a workflow is called: as its definition says, or in the user's
/// language when it is tern's own.
pub(super) fn title(entry: &Entry, cx: &App) -> String {
    match entry {
        Entry::Definition(definition) => definition_title(definition).to_owned(),
        Entry::BuiltIn(template) => names(&template.name, cx).workflow().to_owned(),
    }
}

/// What names a workflow besides: the file of a definition, or the id of one of
/// tern's own.
pub(super) fn name<'a>(entry: &'a Entry) -> &'a str {
    match entry {
        Entry::Definition(definition) => &definition.name,
        Entry::BuiltIn(template) => &template.name,
    }
}

/// One without a title, as when no run can follow its file, goes by its name.
fn definition_title(definition: &WorkflowDefinition) -> &str {
    let title = definition.title.as_deref();
    title.unwrap_or(&definition.name)
}

impl Render for LibraryPane {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        self.fixed.start_frame();
        self.stops.start_frame();
        let scroll = self.inspector.scroll();
        self.stops.follow_focus(scroll, scroll.bounds(), window, cx);
        let panes = cx.processor(Self::render_panes);
        div().size_full().min_w_0().child(in_room(panes))
    }
}
