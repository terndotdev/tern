//! What the thread's runs changed, in a tab of the panel beside the
//! conversation: the whole thread's changes or one turn's, a file at a time.
//! It shows a stash's changes too, picked in the Source Control tab.
//!
//! Ported from `DiffPanel` in `upstream/apps/web/src/components`, with its
//! turn scopes and a unified view. The patch is indexed off the UI thread,
//! a file's lines are read when it shows, and only the lines in view draw.
//! Cmd-F finds text in the file that shows, with the bar the terminal
//! finds with.

use std::rc::Rc;

use gpui_kit::component::button::{Button, ButtonVariants as _};
use gpui_kit::component::input::{InputEvent, InputState};
use gpui_kit::component::menu::{ContextMenuExt as _, DropdownMenu as _, PopupMenuItem};
use gpui_kit::component::*;
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;
use tern_git::changes::{Scope, TurnChanges};
use tern_git::diff::{self, FileDiff, FileStatus, Line, LineKind, LineMatch, Patch};
use tern_git::stash::{Action, Stash};
use tern_protocol::diff::TurnDiff;
use tern_protocol::ids::ThreadId;
use tern_ui::Sends;
use tern_ui::find_bar;
use tern_ui::look::{self, Lucide};

use crate::stash;
use crate::text::t;

/// The key context of the tab, which keeps Cmd-F for its own find.
pub const CONTEXT: &str = "ChangesPanel";

/// How tall a changed file's row is, and the most rows the list shows
/// before it scrolls.
const FILE_ROW_HEIGHT: f32 = 24.;
const FILE_ROWS: usize = 8;

/// What the panel asks of the workspace.
pub enum ChangesEvent {
    /// The changes of a thread between two turn counts, to fetch.
    Load(ThreadId, (u64, u64)),
    /// A changed file to open in its own tab, by its path from the thread's
    /// folder.
    OpenFile(String),
    /// A changed file whose path to copy.
    CopyPath(String),
    /// The panel went back from a stash's changes to the thread's.
    StashLeft,
}

impl EventEmitter<ChangesEvent> for ChangesPanel {}

enum Load {
    /// The thread has no turn to diff yet.
    Nothing,
    Loading,
    Loaded(Rc<Patch>),
    Failed(SharedString),
}

impl Load {
    fn keep_during_read(&self, same_scope: bool) -> bool {
        same_scope && matches!(self, Self::Loaded(_) | Self::Failed(_))
    }
}

/// What the Changes tab does to the stash whose changes show, from the
/// buttons in its header.
pub type StashActions = Sends<Action>;

/// The stash whose changes show in place of the thread's.
struct ShownStash {
    stash: Stash,
    actions: StashActions,
}

pub struct ChangesPanel {
    thread: Option<ThreadId>,
    stash: Option<ShownStash>,
    /// The thread's turns, latest first.
    turns: Vec<TurnChanges>,
    /// The scope the user picked. A turn that is gone shows the latest.
    chosen: Scope,
    /// The range of turn counts shown or on its way.
    range: Option<(u64, u64)>,
    load: Load,
    /// The file that shows, and its lines.
    selected: usize,
    lines: Rc<[Line]>,
    /// The longest line, which sets how wide the lines scroll.
    widest: Option<usize>,
    /// Digits in the largest line number.
    digits: usize,
    scroll: UniformListScrollHandle,
    files_scroll: UniformListScrollHandle,
    _indexing: Option<Task<()>>,
    focus: FocusHandle,
    /// Find in the file that shows, while its bar is open.
    find: Option<Find>,
}

/// Find in the file that shows: the query, and where it occurs.
struct Find {
    input: Entity<InputState>,
    _input_events: Subscription,
    /// The query the matches are for.
    query: String,
    found: Rc<[LineMatch]>,
    selected: Option<usize>,
}

impl Focusable for ChangesPanel {
    fn focus_handle(&self, _: &App) -> FocusHandle {
        self.focus.clone()
    }
}

impl ChangesPanel {
    pub fn new(cx: &mut Context<Self>) -> Self {
        Self {
            thread: None,
            stash: None,
            turns: Vec::new(),
            chosen: Scope::Thread,
            range: None,
            load: Load::Nothing,
            selected: 0,
            lines: Rc::from([]),
            widest: None,
            digits: 1,
            scroll: UniformListScrollHandle::new(),
            files_scroll: UniformListScrollHandle::new(),
            _indexing: None,
            focus: cx.focus_handle(),
            find: None,
        }
    }

    /// Opens find over the file that shows, or brings the open one forward
    /// with its query selected, as Cmd-F does. With no file showing there
    /// is nothing to find in, and it does nothing.
    pub fn open_find(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.patch().is_none_or(|patch| patch.files().is_empty()) {
            return;
        }
        if self.find.is_none() {
            let input = cx.new(|cx| InputState::new(window, cx).placeholder(t(cx).find_in_changes));
            let events = cx.subscribe(&input, |this, _, event: &InputEvent, cx| match event {
                InputEvent::Change => this.query_changed(cx),
                InputEvent::PressEnter { shift, .. } => {
                    this.find_step(if *shift { -1 } else { 1 }, cx)
                }
                _ => {}
            });
            self.find = Some(Find {
                input,
                _input_events: events,
                query: String::new(),
                found: Rc::from([]),
                selected: None,
            });
        }
        if let Some(find) = &self.find {
            find.input.update(cx, |input, cx| {
                input.focus(window, cx);
                input.select_all(window, cx);
            });
        }
        cx.notify();
    }

    /// Says the open find's placeholder in the language the window shows now.
    fn relocalize_find(&self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(find) = &self.find else {
            return;
        };
        let placeholder = t(cx).find_in_changes;
        if find.input.read(cx).presentation().placeholder().as_ref() != placeholder {
            find.input.update(cx, |input, cx| {
                input.set_placeholder(placeholder, window, cx)
            });
        }
    }

    /// Closes find and gives the keys back to the tab.
    fn close_find(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.find.take().is_some() {
            window.focus(&self.focus, cx);
            cx.notify();
        }
    }

    /// Finds the query anew once its text changes. The field reports a
    /// change for keys that leave the text as it was, such as Return, and
    /// those keep the match selected.
    fn query_changed(&mut self, cx: &mut Context<Self>) {
        let Some(find) = &mut self.find else {
            return;
        };
        let query = find.input.read(cx).value().to_string();
        if query != find.query {
            find.query = query;
            self.refind(cx);
        }
    }

    /// Finds the query again in the lines that show, selecting the first
    /// match and bringing it into view.
    fn refind(&mut self, cx: &mut Context<Self>) {
        let Some(find) = &mut self.find else {
            return;
        };
        find.found = match &self.load {
            Load::Loaded(patch) => patch.find(&self.lines, &find.query).into(),
            _ => Rc::from([]),
        };
        find.selected = (!find.found.is_empty()).then_some(0);
        self.reveal_match();
        cx.notify();
    }

    /// Selects the match `delta` away, going round at either end.
    fn find_step(&mut self, delta: isize, cx: &mut Context<Self>) {
        let Some(find) = &mut self.find else {
            return;
        };
        find.selected = find_bar::step(find.selected, find.found.len(), delta);
        self.reveal_match();
        cx.notify();
    }

    fn reveal_match(&self) {
        if let Some(found) = self
            .find
            .as_ref()
            .and_then(|find| find.selected.and_then(|selected| find.found.get(selected)))
        {
            self.scroll
                .scroll_to_item(found.line, ScrollStrategy::Center);
        }
    }

    /// Follows the thread on screen and its turns. Another thread starts
    /// from its whole changes.
    pub fn set_turns(
        &mut self,
        thread: Option<ThreadId>,
        turns: Vec<TurnChanges>,
        cx: &mut Context<Self>,
    ) {
        if thread != self.thread {
            self.thread = thread;
            if self.stash.take().is_some() {
                cx.emit(ChangesEvent::StashLeft);
            }
            self.chosen = Scope::Thread;
            self.range = None;
            self.load = Load::Nothing;
            self.turns.clear();
            cx.notify();
        }
        if turns != self.turns {
            let same_scope = self.chosen.resolve(&turns) == self.chosen.resolve(&self.turns);
            self.turns = turns;
            self.refresh(same_scope, cx);
            cx.notify();
        }
    }

    /// Shows the changes `scope` holds.
    pub fn show(&mut self, scope: Scope, cx: &mut Context<Self>) {
        let same_scope = self.chosen == scope;
        self.chosen = scope;
        self.leave_stash(cx);
        self.refresh(same_scope, cx);
        cx.notify();
    }

    /// Fetches the changes shown again, as after a stash command moved the
    /// folder's files.
    pub fn reload(&mut self, cx: &mut Context<Self>) {
        if self.stash.is_none() {
            self.range = None;
            self.refresh(true, cx);
        }
    }

    /// The commit of the stash whose changes show, if one shows.
    pub fn shown_stash(&self) -> Option<&str> {
        self.stash.as_ref().map(|shown| shown.stash.oid.as_str())
    }

    /// Shows the changes of `stash` in place of the thread's, once they
    /// arrive in [`Self::receive_stash`].
    pub fn show_stash(&mut self, stash: Stash, actions: StashActions, cx: &mut Context<Self>) {
        self.stash = Some(ShownStash { stash, actions });
        self.range = None;
        self._indexing = None;
        self.select_none();
        self.load = Load::Loading;
        cx.notify();
    }

    /// Takes in a stash's changes as a patch, if that stash still shows.
    pub fn receive_stash(
        &mut self,
        oid: &str,
        result: Result<String, String>,
        cx: &mut Context<Self>,
    ) {
        if self.shown_stash() != Some(oid) {
            return;
        }
        let patch = match result {
            Ok(patch) => patch,
            Err(error) => {
                self.load = Load::Failed(error.into());
                cx.notify();
                return;
            }
        };
        let parsed = cx.background_spawn(async move { Patch::parse(&patch) });
        let oid = oid.to_owned();
        self._indexing = Some(cx.spawn(async move |this, cx| {
            let patch = parsed.await;
            let _ = this.update(cx, |this, cx| {
                if this.shown_stash() == Some(oid.as_str()) {
                    this.load = Load::Loaded(Rc::new(patch));
                    this.select(0, cx);
                }
            });
        }));
    }

    /// Goes back from a stash's changes to the thread's.
    pub fn leave_stash(&mut self, cx: &mut Context<Self>) {
        if self.stash.take().is_some() {
            self.range = None;
            self._indexing = None;
            self.select_none();
            self.load = Load::Nothing;
            self.refresh(false, cx);
            cx.emit(ChangesEvent::StashLeft);
            cx.notify();
        }
    }

    /// Fetches the changes the scope holds now, unless they are the ones
    /// shown or on their way, or a stash shows in their place.
    fn refresh(&mut self, same_scope: bool, cx: &mut Context<Self>) {
        if self.stash.is_some() {
            return;
        }
        let range = self.chosen.range(&self.turns);
        if range == self.range {
            return;
        }
        self.range = range;
        self._indexing = None;
        match (self.thread.clone(), range) {
            (Some(thread), Some(range)) => {
                if !self.load.keep_during_read(same_scope) {
                    self.select_none();
                    self.load = Load::Loading;
                }
                cx.emit(ChangesEvent::Load(thread, range));
            }
            _ => {
                self.select_none();
                self.load = Load::Nothing;
            }
        }
    }

    /// Takes in the changes the server sent, if they are still the ones
    /// asked for.
    pub fn receive(
        &mut self,
        thread: &ThreadId,
        range: (u64, u64),
        result: Result<TurnDiff, String>,
        cx: &mut Context<Self>,
    ) {
        if self.thread.as_ref() != Some(thread) || self.range != Some(range) {
            return;
        }
        let diff = match result {
            Ok(diff) => diff,
            Err(error) => {
                self.load = Load::Failed(error.into());
                cx.notify();
                return;
            }
        };
        let patch = cx.background_spawn(async move { Patch::from_turn_diff(&diff) });
        self._indexing = Some(cx.spawn(async move |this, cx| {
            let patch = patch.await;
            let _ = this.update(cx, |this, cx| {
                if this.range == Some(range) {
                    this.load = Load::Loaded(Rc::new(patch));
                    this.select(0, cx);
                }
            });
        }));
    }

    fn patch(&self) -> Option<&Rc<Patch>> {
        match &self.load {
            Load::Loaded(patch) => Some(patch),
            _ => None,
        }
    }

    fn select_none(&mut self) {
        self.selected = 0;
        self.lines = Rc::from([]);
        self.widest = None;
        self.digits = 1;
        if let Some(find) = &mut self.find {
            find.found = Rc::from([]);
            find.selected = None;
        }
    }

    /// Shows the file at `index`, reading its lines.
    fn select(&mut self, index: usize, cx: &mut Context<Self>) {
        let Some(patch) = self.patch().cloned() else {
            return;
        };
        self.selected = index;
        self.lines = patch.lines(index).into();
        self.widest = (0..self.lines.len()).max_by_key(|line| self.lines[*line].len());
        let largest = self
            .lines
            .iter()
            .filter_map(|line| line.old.max(line.new))
            .max()
            .unwrap_or(1);
        self.digits = largest.to_string().len();
        self.scroll.scroll_to_item(0, ScrollStrategy::Top);
        // An open find looks through the file that shows now.
        self.refind(cx);
        cx.notify();
    }

    /// What the scope picker says for `scope`.
    fn scope_label(&self, scope: Scope, cx: &App) -> String {
        let t = t(cx);
        match scope {
            Scope::Thread => t.whole_thread.to_owned(),
            Scope::Turn(count) if self.turns.first().map(|turn| turn.turn_count) == Some(count) => {
                (t.latest_turn)(count)
            }
            Scope::Turn(count) => (t.turn_number)(count),
        }
    }

    /// What the scope picker says for the stash that shows, if one does.
    fn stash_label(&self, cx: &App) -> Option<String> {
        let shown = self.stash.as_ref()?;
        Some((t(cx).stash_scope)(&stash::title(&shown.stash, cx)))
    }

    fn render_header(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = cx.theme();
        let shown = self.chosen.resolve(&self.turns);
        let mut scopes = vec![Scope::Thread];
        scopes.extend(self.turns.iter().map(|turn| Scope::Turn(turn.turn_count)));
        let choices: Vec<(Scope, String)> = scopes
            .into_iter()
            .map(|scope| (scope, self.scope_label(scope, cx)))
            .collect();
        let stash = self.stash_label(cx);
        let panel = cx.weak_entity();
        let label = stash.clone().unwrap_or_else(|| self.scope_label(shown, cx));
        let picker = Button::new("changes-scope")
            .ghost()
            .xsmall()
            .label(label)
            .dropdown_caret(true)
            .disabled(self.turns.is_empty() && stash.is_none())
            .dropdown_menu(move |menu, _, _| {
                let menu = match &stash {
                    Some(label) => menu
                        .item(PopupMenuItem::new(label.clone()).checked(true))
                        .separator(),
                    None => menu,
                };
                let in_stash = stash.is_some();
                choices.iter().fold(menu, |menu, (scope, label)| {
                    let (scope, panel) = (*scope, panel.clone());
                    menu.item(
                        PopupMenuItem::new(label.clone())
                            .checked(!in_stash && scope == shown)
                            .on_click(move |_, _, cx| {
                                // The workspace drops the panel only with its tab.
                                let _ = panel.update(cx, |panel, cx| panel.show(scope, cx));
                            }),
                    )
                })
            });
        let totals = self
            .patch()
            .filter(|patch| !patch.files().is_empty())
            .map(|patch| {
                h_flex()
                    .gap_2()
                    .child((t(cx).files_changed)(patch.files().len() as u64))
                    .child(counts(patch.additions(), patch.deletions(), cx))
            });
        // The picker's own padding lines its text up with the rows below.
        look::panel_header(cx)
            .pl_1()
            .gap_2()
            .text_xs()
            .text_color(theme.muted_foreground)
            .child(picker)
            .child(div().flex_1())
            .children(totals)
            .children(self.render_stash_actions(cx))
    }

    /// For a stash that shows, buttons to apply, pop or drop it.
    fn render_stash_actions(&self, cx: &App) -> Option<impl IntoElement + use<>> {
        let actions = self.stash.as_ref()?.actions.clone();
        let t = t(cx);
        let button = |action: Action, icon: Lucide, tooltip: &'static str| {
            let actions = actions.clone();
            look::icon_button(
                SharedString::from(format!("shown-stash-{action:?}")),
                icon,
                tooltip,
            )
            .on_click(move |_, _, cx| actions.send(action, cx))
        };
        Some(
            h_flex()
                .flex_none()
                .gap_0p5()
                .child(button(
                    Action::Apply,
                    Lucide::ArrowDownToLine,
                    t.stash_apply,
                ))
                .child(button(Action::Pop, Lucide::ArchiveRestore, t.stash_pop))
                .child(button(Action::Drop, Lucide::Trash, t.stash_drop)),
        )
    }

    fn render_files(&self, patch: &Rc<Patch>, cx: &mut Context<Self>) -> impl IntoElement {
        let count = patch.files().len();
        let (patch, selected, panel) = (patch.clone(), self.selected, cx.weak_entity());
        let list = uniform_list("changed-files", count, move |range, _, cx| {
            range
                .map(|index| file_row(index, &patch.files()[index], index == selected, &panel, cx))
                .collect()
        })
        .track_scroll(&self.files_scroll)
        .size_full();
        div()
            .flex_none()
            .h(px(FILE_ROW_HEIGHT * count.min(FILE_ROWS) as f32))
            // The rows' fills sit 4px in, as the Files tab's.
            .px_1()
            .border_b_1()
            .border_color(cx.theme().border)
            .child(list)
    }

    fn render_diff(&self, patch: &Rc<Patch>, cx: &mut Context<Self>) -> AnyElement {
        let theme = cx.theme();
        let Some(file) = patch.files().get(self.selected) else {
            return Empty.into_any_element();
        };
        let mut title = file.path.clone();
        if let Some(old) = &file.old_path {
            title = format!("{title}, {}", (t(cx).renamed_from)(old));
        }
        let header = div()
            .flex_none()
            .px_3()
            .py_1()
            .border_b_1()
            .border_color(theme.border)
            .text_xs()
            .truncate()
            .text_color(theme.muted_foreground)
            .child(title);
        let body = if file.binary || self.lines.is_empty() {
            div()
                .p_3()
                .text_sm()
                .text_color(theme.muted_foreground)
                .child(if file.binary {
                    t(cx).binary_file
                } else {
                    t(cx).nothing_changed
                })
                .into_any_element()
        } else {
            let (patch, lines, digits) = (patch.clone(), self.lines.clone(), self.digits);
            let (found, selected) = match &self.find {
                Some(find) => (find.found.clone(), find.selected),
                None => (Rc::from([]), None),
            };
            uniform_list("diff-lines", lines.len(), move |range, _, cx| {
                range
                    .map(|index| {
                        let marks = line_marks(&found, selected, index);
                        line_row(&patch, &lines[index], digits, &marks, cx)
                    })
                    .collect()
            })
            .track_scroll(&self.scroll)
            .with_horizontal_sizing_behavior(ListHorizontalSizingBehavior::Unconstrained)
            .with_width_from_item(self.widest)
            .size_full()
            .into_any_element()
        };
        v_flex()
            .flex_1()
            .min_h_0()
            .child(header)
            .child(
                div()
                    .relative()
                    .flex_1()
                    .min_h_0()
                    .child(body)
                    .children(self.render_find(cx)),
            )
            .into_any_element()
    }

    /// The find bar over the file's lines, while find is open.
    fn render_find(&self, cx: &mut Context<Self>) -> Option<AnyElement> {
        let find = self.find.as_ref()?;
        let (step, close) = (cx.weak_entity(), cx.weak_entity());
        Some(
            find_bar::find_bar(
                "changes-find",
                &find.input,
                find.selected,
                find.found.len(),
                move |delta, _, cx| {
                    let _ = step.update(cx, |this, cx| this.find_step(delta, cx));
                },
                move |window, cx| {
                    let _ = close.update(cx, |this, cx| this.close_find(window, cx));
                },
                cx,
            )
            .absolute()
            .top_2()
            .right_3()
            .into_any_element(),
        )
    }

    fn render_note(&self, text: impl Into<SharedString>, color: Hsla) -> AnyElement {
        div()
            .p_3()
            .text_sm()
            .text_color(color)
            .child(text.into())
            .into_any_element()
    }
}

impl Render for ChangesPanel {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        self.relocalize_find(window, cx);
        let theme = cx.theme().clone();
        let t = t(cx);
        let body = match &self.load {
            Load::Nothing => look::empty_state(
                Lucide::FileDiff,
                t.no_changes_yet,
                Some(t.no_changes_yet_hint.into()),
                cx,
            )
            .into_any_element(),
            Load::Loading => changes_skeleton(t.loading_changes, cx).into_any_element(),
            Load::Failed(error) => {
                self.render_note((t.could_not_load_changes)(error), theme.danger)
            }
            Load::Loaded(patch) if patch.files().is_empty() => {
                look::empty_state(Lucide::FileDiff, t.nothing_changed, None, cx).into_any_element()
            }
            Load::Loaded(patch) => {
                let patch = patch.clone();
                v_flex()
                    .flex_1()
                    .min_h_0()
                    .when(patch.is_truncated(), |this| {
                        this.child(
                            div()
                                .flex_none()
                                .px_3()
                                .py_1()
                                .text_xs()
                                .text_color(theme.warning)
                                .child(t.diff_cut_short),
                        )
                    })
                    .child(self.render_files(&patch, cx))
                    .child(self.render_diff(&patch, cx))
                    .into_any_element()
            }
        };
        v_flex()
            .key_context(CONTEXT)
            .track_focus(&self.focus)
            .size_full()
            .child(self.render_header(cx))
            .child(v_flex().flex_1().min_h_0().child(body))
    }
}

fn changes_skeleton(label: &'static str, cx: &App) -> Stateful<Div> {
    use look::SkeletonShape::{Line, Pill};

    let border = cx.theme().border;
    let file = |width| {
        h_flex()
            .h(px(FILE_ROW_HEIGHT))
            .px_2()
            .gap_2()
            .child(look::skeleton(Line, cx).size_2())
            .child(look::skeleton(Line, cx).w(px(width)).h_2().min_w_0())
            .child(look::skeleton(Pill, cx).ml_auto().w_8().h_2())
    };
    v_flex()
        .id("changes-loading")
        .role(Role::ProgressIndicator)
        .aria_label(label)
        .size_full()
        .overflow_hidden()
        .child(
            v_flex()
                .border_b_1()
                .border_color(border)
                .children([132., 184., 104.].map(file)),
        )
        .child(
            div()
                .h_6()
                .px_3()
                .flex()
                .items_center()
                .border_b_1()
                .border_color(border)
                .child(look::skeleton(Line, cx).w_32().h_2()),
        )
        .child(
            v_flex()
                .p_2()
                .gap_2()
                .children([55., 72., 46., 80., 56., 35.].map(|width| {
                    h_flex()
                        .gap_2()
                        .child(look::skeleton(Line, cx).w_7().h_2().flex_none())
                        .child(look::skeleton(Line, cx).w(relative(width / 100.)).h_2())
                })),
        )
}

fn format_line_count(count: u64) -> String {
    let digits = count.to_string();
    let mut formatted = String::with_capacity(digits.len() + (digits.len() - 1) / 3);
    for (index, digit) in digits.chars().enumerate() {
        if index > 0 && (digits.len() - index).is_multiple_of(3) {
            formatted.push(',');
        }
        formatted.push(digit);
    }
    formatted
}

/// Lines added and removed, in the theme's colors for each.
pub fn counts(additions: u64, deletions: u64, cx: &App) -> impl IntoElement + use<> {
    let theme = cx.theme();
    h_flex()
        .gap_1()
        .child(
            div()
                .text_color(theme.success)
                .child(format!("+{}", format_line_count(additions))),
        )
        .child(
            div()
                .text_color(theme.danger)
                .child(format!("−{}", format_line_count(deletions))),
        )
}

fn file_row(
    index: usize,
    file: &FileDiff,
    selected: bool,
    panel: &WeakEntity<ChangesPanel>,
    cx: &App,
) -> AnyElement {
    let theme = cx.theme();
    let (letter, color) = match file.status {
        FileStatus::Added => ("A", theme.success),
        FileStatus::Deleted => ("D", theme.danger),
        FileStatus::Renamed => ("R", theme.info),
        FileStatus::Modified => ("M", theme.warning),
    };
    let (folder, name) = match file.path.rsplit_once('/') {
        Some((folder, name)) => (Some(folder.to_owned()), name.to_owned()),
        None => (None, file.path.clone()),
    };
    let (click, menu_panel) = (panel.clone(), panel.clone());
    let (path, exists) = (file.path.clone(), file.status != FileStatus::Deleted);
    h_flex()
        .id(("changed-file", index))
        .w_full()
        .h(px(FILE_ROW_HEIGHT))
        // The text 8px from the panel's edge, with the list's 4px and the
        // border's 1px.
        .px(px(3.))
        .gap_2()
        .text_xs()
        .cursor_pointer()
        .map(|this| look::picked(this, selected, cx))
        .child(div().flex_none().w(px(10.)).text_color(color).child(letter))
        .child(
            h_flex()
                .flex_1()
                .min_w_0()
                .gap_1()
                .overflow_hidden()
                .child(div().flex_none().child(name))
                .children(folder.map(|folder| {
                    div()
                        .min_w_0()
                        .truncate()
                        .text_color(theme.muted_foreground)
                        .child(folder)
                })),
        )
        .child(counts(file.additions, file.deletions, cx))
        .on_click(move |_, _, cx| {
            let _ = click.update(cx, |panel, cx| panel.select(index, cx));
        })
        .context_menu(move |menu, _, cx| {
            let t = t(cx);
            let emit = |event: fn(String) -> ChangesEvent| {
                let (panel, path) = (menu_panel.clone(), path.clone());
                move |_: &ClickEvent, _: &mut Window, cx: &mut App| {
                    let _ = panel.update(cx, |_, cx| cx.emit(event(path.clone())));
                }
            };
            menu.item(
                PopupMenuItem::new(t.link_open_in_tern)
                    .disabled(!exists)
                    .on_click(emit(ChangesEvent::OpenFile)),
            )
            .item(PopupMenuItem::new(t.copy_path).on_click(emit(ChangesEvent::CopyPath)))
        })
        .into_any_element()
}

/// One line of a file's diff: its numbers before and after, and its text on
/// the color of what happened to it.
/// The matches find marks in the line at `index`: each range, and whether
/// it is the selected match.
fn line_marks(
    found: &[LineMatch],
    selected: Option<usize>,
    index: usize,
) -> Vec<(std::ops::Range<usize>, bool)> {
    let start = found.partition_point(|found| found.line < index);
    found[start..]
        .iter()
        .enumerate()
        .take_while(|(_, found)| found.line == index)
        .map(|(offset, found)| (found.range.clone(), selected == Some(start + offset)))
        .collect()
}

fn line_row(
    patch: &Patch,
    line: &Line,
    digits: usize,
    marks: &[(std::ops::Range<usize>, bool)],
    cx: &App,
) -> AnyElement {
    let theme = cx.theme();
    let (sign, background, color) = match line.kind {
        LineKind::Added => ("+", Some(theme.success.opacity(0.14)), theme.foreground),
        LineKind::Removed => ("-", Some(theme.danger.opacity(0.14)), theme.foreground),
        LineKind::Hunk => ("", Some(theme.muted), theme.muted_foreground),
        LineKind::NoNewline => ("", None, theme.muted_foreground),
        LineKind::Context => (" ", None, theme.foreground),
    };
    let text: SharedString = diff::shown_text(patch.text(line)).into_owned().into();
    let text = if marks.is_empty() {
        StyledText::new(text)
    } else {
        let colors = look::find_match(cx);
        let highlights: Vec<_> = marks
            .iter()
            .map(|(range, selected)| {
                let (fill, color) = if *selected {
                    (colors.active_fill, colors.active_text)
                } else {
                    (colors.fill, colors.text)
                };
                let style = HighlightStyle {
                    color: Some(color),
                    background_color: Some(fill),
                    ..Default::default()
                };
                (range.clone(), style)
            })
            .collect();
        StyledText::new(text).with_highlights(highlights)
    };
    let width = px(digits as f32 * 7. + 12.);
    let number = |number: Option<u32>| {
        div()
            .flex_none()
            .w(width)
            .pr_2()
            .text_right()
            .text_color(theme.muted_foreground)
            .children(number.map(|number| number.to_string()))
    };
    h_flex()
        .w_full()
        .font_family(theme.mono_font_family.clone())
        .text_xs()
        .whitespace_nowrap()
        .when_some(background, |this, background| this.bg(background))
        .child(number(line.old))
        .child(number(line.new))
        .child(div().flex_none().w(px(12.)).text_color(color).child(sign))
        .child(div().pr_3().text_color(color).child(text))
        .into_any_element()
}

#[cfg(test)]
mod tests {
    use super::{ChangesPanel, Load, Patch, Rc, format_line_count, line_marks};
    use gpui_kit::TestAppContext;
    use tern_git::diff::LineMatch;
    use tern_l10n::Locale;
    use tern_protocol::ids::ThreadId;
    use tern_ui::Sends;
    use tern_ui::text;

    #[gpui_kit::test]
    fn an_open_find_follows_the_language(cx: &mut TestAppContext) {
        cx.update(|cx| {
            gpui_kit::component::init(cx);
            cx.set_global(text::ChosenLocale(Some(Locale::English)));
        });
        let (panel, cx) = cx.add_window_view(|_, cx| {
            tern_ui::theme::install(cx);
            ChangesPanel::new(cx)
        });
        let thread = ThreadId("thread".into());
        let range = panel.update(cx, |panel, cx| {
            panel.set_turns(Some(thread.clone()), tern_git::testing::turns(), cx);
            panel.range.expect("the turns' changes are asked for")
        });
        let diff = tern_git::testing::turn_diff(range).expect("the range was recorded");
        panel.update(cx, |panel, cx| panel.receive(&thread, range, Ok(diff), cx));
        cx.run_until_parked();
        cx.update(|window, cx| panel.update(cx, |panel, cx| panel.open_find(window, cx)));

        for locale in [Locale::Korean, Locale::English] {
            cx.update(|window, cx| {
                cx.set_global(text::ChosenLocale(Some(locale)));
                window.draw(cx).clear(cx);
            });
            panel.read_with(cx, |panel, cx| {
                let find = panel.find.as_ref().expect("the find bar stays open");
                let shown = find.input.read(cx).presentation().placeholder().clone();
                assert_eq!(shown, crate::text::text(locale).find_in_changes);
            });
        }
    }

    #[gpui_kit::test]
    fn the_scope_of_a_shown_stash_follows_the_language(cx: &mut TestAppContext) {
        let stash = tern_git::testing::stashes(jiff::Timestamp::UNIX_EPOCH).remove(0);
        let title = stash.message.clone();
        cx.update(gpui_kit::component::init);
        let (panel, cx) = cx.add_window_view(|_, cx| {
            tern_ui::theme::install(cx);
            ChangesPanel::new(cx)
        });
        panel.update_in(cx, |panel, window, cx| {
            let window = window.window_handle();
            let actions = Sends::new(cx.weak_entity(), window, |_| (), |_, (), _, _| {});
            panel.show_stash(stash, actions, cx)
        });
        for locale in [Locale::Korean, Locale::English] {
            cx.update(|_, cx| cx.set_global(text::ChosenLocale(Some(locale))));
            let label = panel.read_with(cx, |panel, cx| panel.stash_label(cx));
            let expected = (crate::text::text(locale).stash_scope)(&title);
            assert_eq!(label, Some(expected));
        }
    }

    #[test]
    fn a_reread_keeps_an_empty_diff_or_error_for_the_same_scope() {
        for result in [
            Load::Loaded(Rc::new(Patch::parse(""))),
            Load::Failed("unavailable".into()),
        ] {
            assert!(result.keep_during_read(true));
            assert!(!result.keep_during_read(false));
        }
        assert!(!Load::Nothing.keep_during_read(true));
    }

    #[test]
    fn a_line_marks_its_own_matches_and_the_selected_one() {
        let found = [
            LineMatch {
                line: 1,
                range: 0..2,
            },
            LineMatch {
                line: 3,
                range: 0..1,
            },
            LineMatch {
                line: 3,
                range: 4..5,
            },
        ];
        assert!(line_marks(&found, None, 0).is_empty());
        assert_eq!(line_marks(&found, Some(0), 1), [(0..2, true)]);
        assert_eq!(
            line_marks(&found, Some(2), 3),
            [(0..1, false), (4..5, true)]
        );
    }

    #[test]
    fn line_counts_group_digits_by_thousands() {
        for (count, expected) in [
            (0, "0"),
            (346, "346"),
            (999, "999"),
            (1_000, "1,000"),
            (10_095, "10,095"),
            (1_000_001, "1,000,001"),
            (u64::MAX, "18,446,744,073,709,551,615"),
        ] {
            assert_eq!(format_line_count(count), expected, "count: {count}");
        }
    }
}
