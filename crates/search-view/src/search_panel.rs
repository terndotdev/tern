//! The Search tab of the panel beside the conversation: the text of the
//! files in the thread's folder, found by the server.
//!
//! Ported from `ProjectContentSearchDialog` in
//! `upstream/apps/web/src/components/search`, as a panel tool rather than a
//! dialog, so the conversation stays in view. The lines are grouped by file,
//! and only the rows in view draw.

use std::collections::HashSet;
use std::rc::Rc;

use gpui_kit::component::button::{Button, ButtonVariants as _};
use gpui_kit::component::input::{self, Input, InputEvent, InputState};
use gpui_kit::component::menu::{ContextMenuExt as _, PopupMenuItem};
use gpui_kit::component::*;
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;
use tern_core::RpcError;
use tern_l10n::Locale;
use tern_protocol::project::{
    SEARCH_CONTENTS_QUERY_MAX_LENGTH, SearchContentsInput, SearchContentsResult,
};
use tern_search::project_search::{
    DEBOUNCE_MS, Failure, Options, Query, Received, Results, Row, SCAN_RETRY_MS, Search, Status,
    Step, Ticket,
};

use tern_ui::look::{self, Lucide, SkeletonShape::*};
use tern_ui::text;

use crate::text::t;

/// How tall each row is, a file's or a line's, as Orca's tool rows.
const ROW_HEIGHT: f32 = 26.;

/// What the tab asks of the workspace.
#[derive(Clone)]
pub enum SearchEvent {
    /// Search with this input, in place of any search still out.
    Search(Ticket, SearchContentsInput),
    /// Stop the search still out.
    Cancel,
    /// Open a file, by its path from the folder searched, at a line.
    Open(String, u32),
    /// Copy this text.
    Copy(String),
}

impl EventEmitter<SearchEvent> for SearchPanel {}

/// The key context of the Search tab, where Cmd-F goes to its query.
pub const CONTEXT: &str = "ProjectSearch";

pub struct SearchPanel {
    search: Search,
    /// Holds focus after a press on the tab outside its query.
    focus: FocusHandle,
    query: Entity<InputState>,
    options: Options,
    /// The lines of the last answer, shared with the list as it draws.
    shown: Option<Rc<Results>>,
    /// The files whose lines are folded away, by path.
    collapsed: HashSet<String>,
    rows: Rc<[Row]>,
    /// The row the keyboard is on, opened by Enter.
    selected: Option<usize>,
    /// Digits in the largest line number shown.
    digits: usize,
    scroll: UniformListScrollHandle,
    locale: Locale,
    _wait: Option<Task<()>>,
    _query_changes: Subscription,
}

impl SearchPanel {
    pub fn new(window: &mut Window, cx: &mut Context<Self>) -> Self {
        let locale = text::locale(cx);
        let placeholder = crate::text::text(locale).search_files_placeholder;
        let query = cx.new(|cx| InputState::new(window, cx).placeholder(placeholder));
        let query_changes = cx.subscribe(&query, |this, _, event: &InputEvent, cx| match event {
            InputEvent::Change => this.query_changed(cx),
            InputEvent::PressEnter { .. } => this.open_selected(cx),
            _ => {}
        });
        Self {
            search: Search::default(),
            focus: cx.focus_handle(),
            query,
            options: Options::default(),
            shown: None,
            collapsed: HashSet::new(),
            rows: Rc::from([]),
            selected: None,
            digits: 1,
            scroll: UniformListScrollHandle::new(),
            locale,
            _wait: None,
            _query_changes: query_changes,
        }
    }

    /// Puts the cursor in the query with its text selected, to type over.
    pub fn focus(&self, window: &mut Window, cx: &mut Context<Self>) {
        self.query.focus_handle(cx).focus(window, cx);
        window.dispatch_action(Box::new(input::SelectAll), cx);
    }

    pub fn is_focused(&self, window: &Window, cx: &App) -> bool {
        self.query.focus_handle(cx).is_focused(window)
    }

    /// The folder searched, if any.
    pub fn folder(&self) -> Option<&str> {
        self.search.cwd()
    }

    /// Searches the folder of the thread on screen, or none.
    pub fn set_folder(&mut self, cwd: Option<String>, cx: &mut Context<Self>) {
        if self.search.cwd() == cwd.as_deref() {
            return;
        }
        let step = self.search.set_folder(cwd);
        self.collapsed.clear();
        self.take_results();
        self.follow(step, cx);
    }

    /// Sends the search again while it waits for an answer, as after
    /// another search took its place on the server.
    pub fn ask_again(&mut self, cx: &mut Context<Self>) {
        if *self.search.status() == Status::Searching {
            self.query_changed(cx);
        }
    }

    fn query_changed(&mut self, cx: &mut Context<Self>) {
        let query = Query {
            text: self.query.read(cx).value().to_string(),
            options: self.options,
        };
        let step = self.search.set_query(query);
        if self.search.results().is_none() {
            self.collapsed.clear();
            self.take_results();
        }
        self.follow(step, cx);
    }

    fn toggle(&mut self, toggle: fn(&mut Options), cx: &mut Context<Self>) {
        toggle(&mut self.options);
        self.query_changed(cx);
    }

    /// Does what a change to the query or folder calls for.
    fn follow(&mut self, step: Step, cx: &mut Context<Self>) {
        match step {
            Step::Cancel => {
                self._wait = None;
                self.take_results();
                cx.emit(SearchEvent::Cancel);
            }
            Step::Wait(ticket) => self.send_after(ticket, DEBOUNCE_MS, cx),
        }
        cx.notify();
    }

    /// Sends the search for `ticket` after `ms`, unless the query changes
    /// first.
    fn send_after(&mut self, ticket: Ticket, ms: u64, cx: &mut Context<Self>) {
        self._wait = Some(cx.spawn(async move |this, cx| {
            cx.background_executor()
                .timer(std::time::Duration::from_millis(ms))
                .await;
            let _ = this.update(cx, |this, cx| {
                if let Some((ticket, input)) = this.search.due(ticket) {
                    cx.emit(SearchEvent::Search(ticket, input));
                }
            });
        }));
    }

    /// Takes the server's answer to the search the backend sent with
    /// `ticket`'s number.
    pub fn receive(
        &mut self,
        ticket: u64,
        result: Result<SearchContentsResult, RpcError>,
        cx: &mut Context<Self>,
    ) {
        let result = result.map_err(|error| Failure::from_rpc(&error));
        match self.search.receive(Ticket(ticket), result) {
            Received::Stale => return,
            Received::Retry(ticket) => self.send_after(ticket, SCAN_RETRY_MS, cx),
            Received::Shown => {
                self.collapsed.clear();
                self.take_results();
                self.scroll.scroll_to_item(0, ScrollStrategy::Top);
            }
        }
        cx.notify();
    }

    /// Lists what the search holds now.
    fn take_results(&mut self) {
        let fresh = self.search.results().cloned().map(Rc::new);
        let same = match (&fresh, &self.shown) {
            (Some(fresh), Some(shown)) => fresh == shown,
            (None, None) => true,
            _ => false,
        };
        if same {
            return;
        }
        self.shown = fresh;
        self.digits = self
            .shown
            .iter()
            .flat_map(|results| &results.groups)
            .flat_map(|group| &group.lines)
            .map(|line| line.number)
            .max()
            .unwrap_or(1)
            .to_string()
            .len();
        self.relist();
    }

    fn relist(&mut self) {
        self.rows = match &self.shown {
            Some(results) => results.rows(&self.collapsed).into(),
            None => Rc::from([]),
        };
        let first_line = self
            .rows
            .iter()
            .position(|row| matches!(row, Row::Line(..)));
        self.selected = self
            .selected
            .filter(|at| *at < self.rows.len())
            .or(first_line);
    }

    fn toggle_file(&mut self, path: &str, cx: &mut Context<Self>) {
        if !self.collapsed.remove(path) {
            self.collapsed.insert(path.to_owned());
        }
        self.relist();
        cx.notify();
    }

    /// Moves the keyboard's row by `step` lines, skipping files.
    fn step_selection(&mut self, step: isize, cx: &mut Context<Self>) {
        let lines: Vec<usize> = (0..self.rows.len())
            .filter(|at| matches!(self.rows[*at], Row::Line(..)))
            .collect();
        if lines.is_empty() {
            return;
        }
        let now = self
            .selected
            .and_then(|at| lines.iter().position(|line| *line == at));
        let next = match now {
            Some(now) => (now as isize + step).rem_euclid(lines.len() as isize) as usize,
            None => 0,
        };
        self.selected = Some(lines[next]);
        self.scroll
            .scroll_to_item(lines[next], ScrollStrategy::Nearest);
        cx.notify();
    }

    fn open_selected(&mut self, cx: &mut Context<Self>) {
        if let Some(Row::Line(file, line)) = self.selected.and_then(|at| self.rows.get(at)) {
            self.open(*file, *line, cx);
        }
    }

    fn open(&mut self, file: usize, line: usize, cx: &mut Context<Self>) {
        let Some(group) = self.shown.as_ref().and_then(|shown| shown.groups.get(file)) else {
            return;
        };
        let Some(found) = group.lines.get(line) else {
            return;
        };
        cx.emit(SearchEvent::Open(group.path.clone(), found.number));
    }

    fn relocalize(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let locale = text::locale(cx);
        if locale != self.locale {
            self.locale = locale;
            let placeholder = crate::text::text(locale).search_files_placeholder;
            self.query.update(cx, |query, cx| {
                query.set_placeholder(placeholder, window, cx)
            });
        }
    }

    fn render_query(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let t = t(cx);
        let options = self.options;
        let toggle = |id: &'static str,
                      icon: Icon,
                      tooltip: &'static str,
                      on: bool,
                      flip: fn(&mut Options),
                      cx: &mut Context<Self>| {
            Button::new(id)
                .ghost()
                .xsmall()
                .icon(icon)
                .tooltip(tooltip)
                .selected(on)
                .on_click(cx.listener(move |this, _, _, cx| this.toggle(flip, cx)))
        };
        let toggles = h_flex()
            .gap_0p5()
            .child(toggle(
                "search-case",
                IconName::CaseSensitive.into(),
                t.match_case,
                options.case_sensitive,
                |options| options.case_sensitive = !options.case_sensitive,
                cx,
            ))
            .child(toggle(
                "search-word",
                Icon::new(Lucide::WholeWord),
                t.match_whole_word,
                options.whole_word,
                |options| options.whole_word = !options.whole_word,
                cx,
            ))
            .child(toggle(
                "search-regex",
                Icon::new(Lucide::Regex),
                t.use_regex,
                options.regex,
                |options| options.regex = !options.regex,
                cx,
            ));
        // Up and Down move through the lines while the cursor is in the query.
        look::panel_header(cx)
            .px_2()
            .capture_action(cx.listener(|this, _: &input::MoveUp, _, cx| {
                cx.stop_propagation();
                this.step_selection(-1, cx);
            }))
            .capture_action(cx.listener(|this, _: &input::MoveDown, _, cx| {
                cx.stop_propagation();
                this.step_selection(1, cx);
            }))
            .child(
                Input::new(&self.query)
                    .small()
                    .prefix(Icon::new(IconName::Search).small())
                    .suffix(toggles)
                    .w_full(),
            )
    }

    /// The line under the query: how many lines matched, or what went wrong.
    fn render_status(&self, cx: &App) -> Option<AnyElement> {
        let (theme, t) = (cx.theme(), t(cx));
        let line = |text: String, color: Hsla| {
            div()
                .flex_none()
                .px_3()
                .py_1()
                .border_b_1()
                .border_color(theme.border)
                .text_xs()
                .text_color(color)
                .child(text)
                .into_any_element()
        };
        let notes = |results: &Results| {
            let mut notes = Vec::new();
            if let Some(error) = &results.invalid_regex {
                notes.push(line((t.search_invalid_regex)(error), theme.danger));
            }
            notes.push(line(
                (t.search_counts)(results.line_count, results.file_count(), results.truncated),
                theme.muted_foreground,
            ));
            if results.truncated {
                notes.push(line(
                    (t.search_showing_first)(results.line_count),
                    theme.warning,
                ));
            }
            v_flex().flex_none().children(notes).into_any_element()
        };
        match self.search.status() {
            Status::Idle => None,
            Status::TooLong => Some(line(
                (t.search_too_long)(SEARCH_CONTENTS_QUERY_MAX_LENGTH),
                theme.danger,
            )),
            Status::Failed(failure) => Some(line(
                (t.search_failed)(match failure {
                    Failure::Other(error) => error,
                    Failure::Indexing => t.search_indexing,
                }),
                theme.danger,
            )),
            Status::Searching => {
                let status = if self.search.is_indexing() {
                    t.search_indexing
                } else {
                    t.searching
                };
                Some(
                    div()
                        .id("search-progress")
                        .flex_none()
                        .role(Role::ProgressIndicator)
                        .aria_label(status)
                        .child(line(status.to_owned(), theme.muted_foreground))
                        .into_any_element(),
                )
            }
            Status::Done => self.shown.as_deref().map(notes),
        }
    }

    fn render_list(&self, results: &Rc<Results>, cx: &mut Context<Self>) -> AnyElement {
        let (rows, results) = (self.rows.clone(), results.clone());
        let (selected, digits, panel) = (self.selected, self.digits, cx.weak_entity());
        let collapsed = self.collapsed.clone();
        uniform_list("search-rows", rows.len(), move |range, _, cx| {
            range
                .map(|at| match rows[at] {
                    Row::File(file) => {
                        let group = &results.groups[file];
                        file_row(at, group, collapsed.contains(&group.path), &panel, cx)
                    }
                    Row::Line(file, line) => line_row(
                        at,
                        &results.groups[file],
                        (file, line),
                        selected == Some(at),
                        digits,
                        &panel,
                        cx,
                    ),
                })
                .collect()
        })
        .track_scroll(&self.scroll)
        .size_full()
        .into_any_element()
    }
}

impl Render for SearchPanel {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        self.relocalize(window, cx);
        let t = t(cx);
        let body = if self.search.cwd().is_none() {
            look::empty_state(
                Lucide::TextSearch,
                t.search_no_folder,
                Some(t.search_no_folder_hint.into()),
                cx,
            )
            .into_any_element()
        } else {
            match (&self.shown, self.search.status()) {
                (Some(results), _) if !results.groups.is_empty() => {
                    let results = results.clone();
                    self.render_list(&results, cx)
                }
                (Some(_), Status::Done | Status::Searching) => {
                    look::empty_state(Lucide::TextSearch, t.search_no_results, None, cx)
                        .into_any_element()
                }
                (_, _) if self.search.shows_skeleton() => results_skeleton(cx).into_any_element(),
                (_, Status::Idle) => look::empty_state(
                    Lucide::TextSearch,
                    t.search_files,
                    Some(t.search_files_hint.into()),
                    cx,
                )
                .into_any_element(),
                _ => Empty.into_any_element(),
            }
        };
        v_flex()
            .key_context(CONTEXT)
            .track_focus(&self.focus)
            .size_full()
            .child(self.render_query(cx))
            .children(self.render_status(cx))
            .child(div().flex_1().min_h_0().child(body))
    }
}

fn results_skeleton(cx: &App) -> Div {
    v_flex()
        .w_full()
        .overflow_hidden()
        .children(
            [(0.38, [0.80, 0.60]), (0.46, [0.67, 0.77])].map(|(file, lines)| {
                v_flex()
                    .child(
                        h_flex()
                            .h(px(ROW_HEIGHT))
                            .px_2()
                            .gap_1p5()
                            .child(look::skeleton(Line, cx).size_3())
                            .child(look::skeleton(Line, cx).size_3p5())
                            .child(look::skeleton(Line, cx).w(relative(file)).h_2p5())
                            .child(look::skeleton(Line, cx).w(relative(0.18)).h_2())
                            .child(div().flex_1())
                            .child(look::skeleton(Pill, cx).w_5().h_3()),
                    )
                    .children(lines.map(|width| {
                        h_flex()
                            .h(px(ROW_HEIGHT))
                            .pl(px(30.))
                            .pr_2()
                            .gap_2()
                            .child(look::skeleton(Line, cx).w_3().h_2())
                            .child(look::skeleton(Line, cx).w(relative(width)).h_2p5())
                    }))
            }),
        )
}

/// A file's row: its name, its folder and how many of its lines matched.
/// A click folds its lines away or back.
fn file_row(
    at: usize,
    group: &tern_search::project_search::FileGroup,
    collapsed: bool,
    panel: &WeakEntity<SearchPanel>,
    cx: &App,
) -> AnyElement {
    let theme = cx.theme();
    let (click, menu_panel) = (panel.clone(), panel.clone());
    let path = group.path.clone();
    let menu_path = group.path.clone();
    h_flex()
        .id(("search-file", at))
        .w_full()
        .h(px(ROW_HEIGHT))
        // 8px in, the border's 1px included.
        .px(px(7.))
        .gap_1p5()
        .text_xs()
        .cursor_pointer()
        .map(|this| look::picked(this, false, cx))
        .child(
            Icon::new(if collapsed {
                IconName::ChevronRight
            } else {
                IconName::ChevronDown
            })
            .xsmall()
            .text_color(theme.muted_foreground),
        )
        .child(
            Icon::new(IconName::File)
                .small()
                .text_color(theme.muted_foreground),
        )
        .child(
            div()
                .flex_none()
                .font_medium()
                .text_color(theme.foreground)
                .child(group.name.clone()),
        )
        .child(
            div()
                .flex_1()
                .min_w_0()
                .truncate()
                .text_color(theme.muted_foreground)
                .child(group.folder.clone()),
        )
        .child(
            div()
                .flex_none()
                .px_1p5()
                .rounded_full()
                .bg(theme.muted)
                .text_color(theme.muted_foreground)
                .child(group.lines.len().to_string()),
        )
        .on_click(move |_, _, cx| {
            let _ = click.update(cx, |panel, cx| panel.toggle_file(&path, cx));
        })
        .context_menu(move |menu, _, cx| path_menu(menu, &menu_panel, &menu_path, None, cx))
        .into_any_element()
}

/// A matching line: its number and its text with the matches marked. A
/// click opens the file at that line.
fn line_row(
    at: usize,
    group: &tern_search::project_search::FileGroup,
    (file, line): (usize, usize),
    selected: bool,
    digits: usize,
    panel: &WeakEntity<SearchPanel>,
    cx: &App,
) -> AnyElement {
    let theme = cx.theme();
    let found = &group.lines[line];
    let mark = HighlightStyle {
        background_color: Some(theme.warning.opacity(0.3)),
        color: Some(theme.foreground),
        ..Default::default()
    };
    let text = StyledText::new(found.text.clone())
        .with_highlights(found.highlights.iter().map(|range| (range.clone(), mark)));
    let (click, menu_panel) = (panel.clone(), panel.clone());
    let (path, number) = (group.path.clone(), found.number);
    h_flex()
        .id(("search-line", at))
        .w_full()
        .h(px(ROW_HEIGHT))
        // 30px and 8px in, the border's 1px included.
        .pl(px(29.))
        .pr(px(7.))
        .gap_2()
        .text_xs()
        .cursor_pointer()
        .map(|this| look::picked(this, selected, cx))
        .child(
            div()
                .flex_none()
                .w(px(digits as f32 * 7. + 4.))
                .text_right()
                .text_color(theme.muted_foreground)
                .child(found.number.to_string()),
        )
        .child(
            div()
                .flex_1()
                .min_w_0()
                .overflow_hidden()
                .whitespace_nowrap()
                .font_family(theme.mono_font_family.clone())
                .text_color(theme.muted_foreground)
                .child(text),
        )
        .on_click(move |_, _, cx| {
            let _ = click.update(cx, |panel, cx| {
                panel.selected = Some(at);
                panel.open(file, line, cx);
            });
        })
        .context_menu(move |menu, _, cx| path_menu(menu, &menu_panel, &path, Some(number), cx))
        .into_any_element()
}

/// The menu of a file's or a line's row: open it, or copy where it is.
fn path_menu(
    menu: menu::PopupMenu,
    panel: &WeakEntity<SearchPanel>,
    path: &str,
    line: Option<u32>,
    cx: &App,
) -> menu::PopupMenu {
    let t = t(cx);
    let emit = |event: SearchEvent| {
        let panel = panel.clone();
        move |_: &ClickEvent, _: &mut Window, cx: &mut App| {
            let _ = panel.update(cx, |_, cx| cx.emit(event.clone()));
        }
    };
    let folder = panel
        .upgrade()
        .and_then(|panel| panel.read(cx).folder().map(str::to_owned))
        .unwrap_or_default();
    let absolute = tern_search::project_search::absolute_path(&folder, path);
    let menu = menu
        .item(
            PopupMenuItem::new(t.link_open_in_tern)
                .on_click(emit(SearchEvent::Open(path.to_owned(), line.unwrap_or(1)))),
        )
        .separator()
        .item(PopupMenuItem::new(t.copy_path).on_click(emit(SearchEvent::Copy(absolute.clone()))))
        .item(
            PopupMenuItem::new(t.copy_relative_path)
                .on_click(emit(SearchEvent::Copy(path.to_owned()))),
        );
    match line {
        Some(line) => menu.item(PopupMenuItem::new(t.copy_path_with_line).on_click(emit(
            SearchEvent::Copy(tern_core::menus::path_at_line(&absolute, line)),
        ))),
        None => menu,
    }
}
