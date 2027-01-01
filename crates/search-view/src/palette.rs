//! The command palette and the file picker: quick pickers that open near the
//! top of the window, filter as the user types, and close with Esc.
//!
//! The palette reads what it lists from the window as it draws ([`Reads`]). Both say what the
//! user asks for there ([`Ask`], [`FileAsk`]).

mod shortcut;

use std::ops::Range;
use std::path::Path;
use std::rc::Rc;

use gpui_kit::base::IndexPath;
use gpui_kit::base::actions::Cancel;
use gpui_kit::component::command::{Command, CommandGroup, CommandItem, CommandState};
use gpui_kit::component::*;
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;
use jiff::Timestamp;
use shortcut::Shortcut;
use tern_core::file_picker::{self, FileMatch};
use tern_protocol::ids::{ProjectId, ThreadId};
use tern_protocol::project::{ProjectEntry, SearchEntriesResult};
use tern_protocol::shell::{ProjectShell, ThreadShell};
use tern_search::palette::{self, Candidate, Listed, Section, Subject, ThreadSubject};
use tern_sidebar_interface::jump_action;
use tern_ui::Sends;

use crate::text::t;
use crate::{RevealPickedFile, ToggleCommandPalette, ToggleFilePicker};

/// The file picker's key context, where Command-Return reveals a file.
pub const FILE_PICKER_CONTEXT: &str = "FilePicker";

/// What the palette finds something in, as the window has it now.
pub struct Content<'a> {
    /// The commands that do something for what is on screen, in the menu
    /// bar's order.
    pub commands: Vec<PaletteCommand>,
    /// Every thread, in the sidebar's order with every shelf and group open.
    pub threads: Vec<PaletteThread<'a>>,
    /// The projects of the server on screen.
    pub projects: &'a [ProjectShell],
    /// Those that it can open a new thread in.
    pub offered: Vec<&'a ProjectShell>,
    /// The threads the sidebar lists first, in its order, which the jump
    /// shortcuts open.
    pub jumps: Vec<ThreadId>,
    /// The thread on screen.
    pub selected: Option<&'a ThreadId>,
}

/// A thread the palette lists, with the branch that it is known by.
pub struct PaletteThread<'a> {
    pub thread: &'a ThreadShell,
    pub branch: Option<&'a str>,
}

/// The rows of the palette by section, in their order.
pub type Sections = Vec<(Section, Vec<Found>)>;

/// Gives the rows for these words.
pub type Finds = Rc<dyn Fn(&str, &App) -> Sections>;

/// Gives what the palette lists, as it draws.
pub struct Reads {
    /// What [`find`] finds for these words in what the window has now.
    pub find: Finds,
    /// Whether the file picker is one of the commands.
    pub offers_files: Rc<dyn Fn(&App) -> bool>,
}

/// What the user asks for in the palette, once that has closed. A command it runs itself.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Ask {
    /// To open this thread, which these words found.
    Thread { thread: ThreadId, query: String },
    /// To open a new thread in this project.
    Project(ProjectId),
    /// To pick a file.
    Files,
}

/// What a row of the command palette does.
enum Pick {
    Command(Box<dyn Action>),
    Thread(ThreadId),
    Project(ProjectId),
}

impl Clone for Pick {
    fn clone(&self) -> Self {
        match self {
            Self::Command(action) => Self::Command(action.boxed_clone()),
            Self::Thread(thread) => Self::Thread(thread.clone()),
            Self::Project(project) => Self::Project(project.clone()),
        }
    }
}

/// A row of the palette, as [`find`] found it.
pub struct Found {
    pick: Pick,
    title: SharedString,
    /// Byte ranges of `title` that matched.
    matched: Vec<Range<usize>>,
    /// Muted words after the title, such as the project and the branch.
    details: Vec<SharedString>,
    /// Whether it is the thread on screen.
    is_current: bool,
    /// The place of a thread among those that the jump shortcuts open.
    jump: Option<usize>,
    checked: bool,
}

/// What a [`Candidate`] is.
#[derive(Debug, Clone, PartialEq)]
enum Key {
    /// The command at this place.
    Command(usize),
    Thread(ThreadId),
    Project(ProjectId),
}

/// A command the palette lists: one of the menu bar's, or a shortcut's.
pub struct PaletteCommand {
    pub label: SharedString,
    /// The menu it is in, which finds it too.
    pub keyword: &'static str,
    pub action: Box<dyn Action>,
    /// A choice or a setting that is on now.
    pub checked: bool,
}

fn candidate(key: Key, subject: Subject<'_>, secondary: bool) -> Candidate<'_, Key> {
    Candidate {
        key,
        subject,
        secondary,
    }
}

/// The rows that `query` finds in `content` at `now`, by section.
pub fn find(query: &str, content: &Content<'_>, now: Timestamp) -> Sections {
    let Content {
        commands,
        threads,
        projects,
        offered,
        jumps,
        selected,
    } = content;
    let project_title = |id: &ProjectId| {
        let mut projects = projects.iter();
        projects
            .find(|project| &project.id == id)
            .map(|project| project.title.as_str())
    };
    let sections = palette::search(
        query,
        commands
            .iter()
            .enumerate()
            .map(|(index, command)| {
                let terms = vec![command.label.as_ref(), command.keyword];
                candidate(Key::Command(index), Subject::Terms(terms), false)
            })
            .collect(),
        threads
            .iter()
            .map(|PaletteThread { thread, branch }| {
                let subject = ThreadSubject {
                    branch: *branch,
                    ..ThreadSubject::new(thread, project_title(&thread.project_id))
                };
                let open = *selected == Some(&thread.id);
                candidate(
                    Key::Thread(thread.id.clone()),
                    Subject::Thread(subject),
                    open,
                )
            })
            .collect(),
        offered
            .iter()
            .map(|project| {
                let terms = vec![project.title.as_str(), project.workspace_root.as_str()];
                candidate(
                    Key::Project(project.id.clone()),
                    Subject::Terms(terms),
                    false,
                )
            })
            .collect(),
        now.as_millisecond() as f64,
    );
    let found = |Listed { key, ranges }: Listed<Key>| {
        Some(match key {
            Key::Command(index) => {
                let command = commands.get(index)?;
                Found {
                    pick: Pick::Command(command.action.boxed_clone()),
                    title: command.label.clone(),
                    matched: palette::byte_ranges(&command.label, &ranges),
                    details: Vec::new(),
                    is_current: false,
                    jump: None,
                    checked: command.checked,
                }
            }
            Key::Thread(id) => {
                let mut threads = threads.iter();
                let PaletteThread { thread, branch } = threads.find(|row| row.thread.id == id)?;
                let details = project_title(&thread.project_id).into_iter().chain(*branch);
                Found {
                    title: thread.title.clone().into(),
                    matched: palette::byte_ranges(&thread.title, &ranges),
                    details: details.map(|detail| detail.to_owned().into()).collect(),
                    is_current: *selected == Some(&id),
                    jump: jumps.iter().position(|jump| *jump == id),
                    checked: false,
                    pick: Pick::Thread(id),
                }
            }
            Key::Project(id) => {
                let project = projects.iter().find(|project| project.id == id)?;
                let root = file_picker::shorten_folder(
                    &project.workspace_root,
                    file_picker::FOLDER_MAX_CHARS,
                );
                Found {
                    title: project.title.clone().into(),
                    matched: palette::byte_ranges(&project.title, &ranges),
                    details: vec![root.into()],
                    is_current: false,
                    jump: None,
                    checked: false,
                    pick: Pick::Project(id),
                }
            }
        })
    };
    sections
        .into_iter()
        .map(|(section, listed)| (section, listed.into_iter().filter_map(found).collect()))
        .collect()
}

/// A row as drawn.
#[derive(Clone)]
struct Row {
    icon: IconName,
    title: SharedString,
    /// Byte ranges of `title` that matched.
    matched: Vec<Range<usize>>,
    /// Muted words after the title, such as the project and the branch.
    details: Vec<SharedString>,
    shortcut: Option<Shortcut>,
    checked: bool,
}

impl Row {
    fn new(icon: IconName, title: impl Into<SharedString>) -> Self {
        Self {
            icon,
            title: title.into(),
            matched: Vec::new(),
            details: Vec::new(),
            shortcut: None,
            checked: false,
        }
    }

    fn item(self) -> CommandItem {
        let label = self.title.clone();
        CommandItem::new()
            .label(label)
            .child(move |_, cx| self.render(cx))
    }

    fn render(&self, cx: &App) -> AnyElement {
        let theme = cx.theme();
        let highlight = HighlightStyle {
            font_weight: Some(FontWeight::BOLD),
            ..Default::default()
        };
        let title = StyledText::new(self.title.clone())
            .with_highlights(self.matched.iter().map(|range| (range.clone(), highlight)));
        h_flex()
            .w_full()
            .min_w_0()
            .gap_2()
            .items_center()
            .child(
                div()
                    .flex_none()
                    .text_color(theme.muted_foreground)
                    .child(self.icon.clone()),
            )
            .child(div().min_w_0().truncate().child(title))
            .children(self.details.iter().map(|detail| {
                div()
                    .min_w_0()
                    .truncate()
                    .text_xs()
                    .text_color(theme.muted_foreground)
                    .child(detail.clone())
            }))
            .child(div().flex_1())
            .when(self.checked, |this| {
                this.child(
                    div()
                        .flex_none()
                        .text_color(theme.muted_foreground)
                        .child(IconName::Check),
                )
            })
            .children(
                self.shortcut
                    .clone()
                    .map(|kbd| div().flex_none().child(kbd)),
            )
            .into_any_element()
    }
}

/// Esc closes a picker at once, even with text typed, as `docs/ui.md` says;
/// the field alone would clear the text first.
fn close_on_escape(element: Div) -> Div {
    element.capture_action(|_: &Cancel, window, cx| {
        window.close_dialog(cx);
        cx.stop_propagation();
    })
}

/// The command palette: commands, threads and projects.
pub struct CommandPalette {
    reads: Reads,
    asks: Sends<Ask>,
    /// Where the window's shortcuts are bound.
    window_focus: FocusHandle,
    state: Entity<CommandState>,
    query: SharedString,
    /// What each listed row does, by section and row, as drawn last.
    shown: Vec<Vec<Pick>>,
}

impl CommandPalette {
    fn new(
        reads: Reads,
        asks: Sends<Ask>,
        window_focus: FocusHandle,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        Self {
            reads,
            asks,
            window_focus,
            state: cx.new(|cx| CommandState::new(window, cx)),
            query: SharedString::default(),
            shown: Vec::new(),
        }
    }

    /// Does what the row at `index` says, once the palette has closed.
    fn confirm(&mut self, index: IndexPath, window: &mut Window, cx: &mut Context<Self>) {
        let rows = self.shown.get(index.section);
        let Some(pick) = rows.and_then(|rows| rows.get(index.row)) else {
            return;
        };
        window.close_dialog(cx);
        let ask = match pick {
            Pick::Command(action) => {
                // Focus is back where it was. When that was nowhere, or on
                // what is no longer drawn, the window takes it to hear the
                // command.
                if !self.window_focus.contains_focused(window, cx) {
                    window.focus(&self.window_focus, cx);
                }
                window.dispatch_action(action.boxed_clone(), cx);
                return;
            }
            Pick::Thread(thread) => Ask::Thread {
                thread: thread.clone(),
                query: self.query.to_string(),
            },
            Pick::Project(project) => Ask::Project(project.clone()),
        };
        self.asks.send(ask, cx);
    }

    /// How `found` draws, with the shortcut that does the same.
    fn row(&self, found: Found, window: &Window, cx: &App) -> Row {
        let Found {
            pick,
            title,
            matched,
            mut details,
            is_current,
            jump,
            checked,
        } = found;
        let shortcut = |action: &dyn Action| {
            window
                .highest_precedence_binding_for_action_in(action, &self.window_focus)
                .or_else(|| window.highest_precedence_binding_for_action(action))
                .and_then(Shortcut::from_binding)
        };
        let (icon, shortcut) = match &pick {
            Pick::Command(action) => (IconName::ChevronRight, shortcut(action.as_ref())),
            Pick::Thread(_) => {
                let jump = jump.and_then(jump_action);
                (
                    IconName::Bot,
                    jump.and_then(|action| shortcut(action.as_ref())),
                )
            }
            Pick::Project(_) => (IconName::Folder, None),
        };
        if is_current {
            details.push(t(cx).current_thread.into());
        }
        Row {
            matched,
            details,
            shortcut,
            checked,
            ..Row::new(icon, title)
        }
    }
}

impl Render for CommandPalette {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let list_height = tern_ui::surfaces::palette_list_height(window, false);
        let t = t(cx);
        let sections = (self.reads.find)(&self.query, cx);
        let picks = |(_, rows): &(Section, Vec<Found>)| {
            let picks = rows.iter().map(|found| found.pick.clone());
            picks.collect::<Vec<_>>()
        };
        self.shown = sections.iter().map(picks).collect();
        let groups = sections.into_iter().map(|(section, rows)| {
            let label = match section {
                Section::Actions => t.palette_actions,
                Section::RecentThreads => t.palette_recent_threads,
                Section::Threads => t.palette_threads,
                Section::Projects => t.palette_projects,
            };
            let rows = rows.into_iter().map(|found| self.row(found, window, cx));
            CommandGroup::new()
                .label(label)
                .items(rows.map(Row::item).collect::<Vec<_>>())
        });
        let groups: Vec<_> = groups.collect();
        let this = cx.weak_entity();
        let on_confirm = this.clone();
        // The palette's rounded surface draws the fill.
        let mut command = tern_ui::surfaces::unfilled(Command::new(&self.state))
            .filterable(false)
            .bordered(false)
            .max_h(list_height)
            .placeholder(t.palette_placeholder)
            .on_query(move |query, _, cx| {
                let query = SharedString::from(query.to_owned());
                let _ = this.update(cx, |this, cx| {
                    this.query = query;
                    cx.notify();
                });
            })
            .on_confirm(move |index, window, cx| {
                let _ = on_confirm.update(cx, |this, cx| this.confirm(index, window, cx));
            })
            .empty(|_, _, cx| empty_note(crate::text::t(cx).palette_no_results, cx));
        for group in groups {
            command = command.group(group);
        }
        let asks = self.asks.clone();
        // Its shortcut does what its row does, and nothing while it has none.
        let offers_files = (self.reads.offers_files)(cx);
        close_on_escape(div())
            .on_action(|_: &ToggleCommandPalette, window, cx| window.close_dialog(cx))
            .when(offers_files, |this| {
                this.on_action(move |_: &ToggleFilePicker, window, cx| {
                    window.close_dialog(cx);
                    asks.send(Ask::Files, cx);
                })
            })
            .child(command)
    }
}

/// A line that says why a picker lists nothing.
fn empty_note(text: impl Into<SharedString>, cx: &App) -> Div {
    div()
        .p_4()
        .text_sm()
        .text_color(cx.theme().muted_foreground)
        .child(text.into())
}

/// What the user asks for in the file picker.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum FileAsk {
    /// To have the files listed that match these words.
    Search(String),
    /// To open the file at this path in the panel beside the conversation, once the picker
    /// has closed.
    Open(String),
    /// The command palette in its place.
    Palette,
}

/// The folder whose files the picker searches.
#[derive(Debug, Clone)]
pub struct PickerTarget {
    pub cwd: String,
    /// The project's name, over the list.
    pub name: String,
}

/// The file picker: the files of the thread on screen, searched on the server.
pub struct FilePicker {
    asks: Sends<FileAsk>,
    target: Option<PickerTarget>,
    /// Whether the server is on this Mac, so a file can show in Finder.
    local: bool,
    state: Entity<CommandState>,
    query: String,
    /// The query last sent to the server.
    asked: Option<String>,
    /// Why nothing can be searched any more.
    gone: Option<SharedString>,
    /// The server's latest answer, with the query it answers.
    answer: Option<(String, Result<Vec<ProjectEntry>, String>)>,
    /// The paths listed, as drawn last.
    shown: Vec<String>,
    /// Waits for typing to pause before searching.
    _wait: Option<Task<()>>,
}

impl FilePicker {
    fn new(
        asks: Sends<FileAsk>,
        target: Option<PickerTarget>,
        local: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        let mut this = Self {
            asks,
            target,
            local,
            state: cx.new(|cx| CommandState::new(window, cx)),
            query: String::new(),
            asked: None,
            gone: None,
            answer: None,
            shown: Vec::new(),
            _wait: None,
        };
        // The first files come at once, without waiting for typing.
        this.ask(cx);
        this
    }

    /// Asks the server for the files that match the query, unless it was the
    /// one asked last.
    fn ask(&mut self, cx: &mut App) {
        if self.target.is_none() {
            return;
        }
        let query = file_picker::server_query(&self.query);
        if self.asked.as_ref() != Some(&query) {
            self.asked = Some(query.clone());
            self.asks.send(FileAsk::Search(query), cx);
        }
    }

    fn set_query(&mut self, query: String, cx: &mut Context<Self>) {
        self.query = query;
        self._wait = Some(cx.spawn(async move |this, cx| {
            cx.background_executor()
                .timer(std::time::Duration::from_millis(file_picker::DEBOUNCE_MS))
                .await;
            let _ = this.update(cx, |this, cx| this.ask(cx));
        }));
        cx.notify();
    }

    /// Says `why` in place of the files, once nobody can search them any more.
    pub fn end(&mut self, why: SharedString, cx: &mut Context<Self>) {
        if self.gone.as_ref() != Some(&why) {
            self.gone = Some(why);
            cx.notify();
        }
    }

    /// Takes the server's answer. One for another folder, or for a query
    /// since replaced, is out of date.
    pub fn receive(
        &mut self,
        cwd: String,
        query: String,
        result: Result<SearchEntriesResult, String>,
        cx: &mut Context<Self>,
    ) {
        let current = self.target.as_ref().is_some_and(|target| target.cwd == cwd);
        if current && self.asked.as_ref() == Some(&query) {
            self.answer = Some((query, result.map(|result| result.entries)));
            cx.notify();
        }
    }

    /// The path of the file at `index`, under the project's folder.
    fn path_at(&self, index: IndexPath) -> Option<String> {
        let target = self.target.as_ref()?;
        let path = self.shown.get(index.row)?;
        Some(tern_core::paths::join(&target.cwd, path))
    }

    /// Opens the file at `index` in the panel beside the conversation.
    fn confirm(&mut self, index: IndexPath, window: &mut Window, cx: &mut Context<Self>) {
        let Some(path) = self.path_at(index) else {
            return;
        };
        window.close_dialog(cx);
        self.asks.send(FileAsk::Open(path), cx);
    }

    /// Shows the highlighted file in Finder, when the server is on this Mac,
    /// and opens it in tern otherwise.
    fn reveal(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(index) = self.state.read(cx).selected_index() else {
            return;
        };
        if !self.local {
            self.confirm(index, window, cx);
            return;
        }
        let Some(path) = self.path_at(index) else {
            return;
        };
        window.close_dialog(cx);
        cx.reveal_path(Path::new(&path));
    }

    /// What the list shows now: the latest answer, narrowed to the query
    /// typed since.
    fn matches(&self) -> Vec<FileMatch> {
        let (None, Some((query, Ok(entries)))) = (&self.gone, &self.answer) else {
            return Vec::new();
        };
        let fresh = *query == file_picker::server_query(&self.query);
        file_picker::matches(entries, &self.query, fresh)
    }

    /// Why the list is empty.
    fn empty_text(&self, cx: &App) -> SharedString {
        if let Some(why) = &self.gone {
            return why.clone();
        }
        let t = t(cx);
        let waiting = self.answer.as_ref().map(|(query, _)| query) != self.asked.as_ref()
            || self.query.trim() != self.asked.as_deref().unwrap_or("").trim();
        match &self.answer {
            Some((_, Err(error))) if !waiting => error.clone().into(),
            _ if waiting || self.answer.is_none() => t.searching_files.into(),
            _ if self.query.trim().is_empty() => t.no_files.into(),
            _ => t.no_matching_files.into(),
        }
    }
}

impl Render for FilePicker {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let t = t(cx);
        let toggles = |element: Div| {
            let asks = self.asks.clone();
            element
                .on_action(|_: &ToggleFilePicker, window, cx| window.close_dialog(cx))
                .on_action(move |_: &ToggleCommandPalette, window, cx| {
                    window.close_dialog(cx);
                    asks.send(FileAsk::Palette, cx);
                })
        };
        let Some(target) = self.target.clone() else {
            return toggles(close_on_escape(div()))
                .child(empty_note(t.open_a_thread_for_files, cx));
        };
        let matches = self.matches();
        self.shown = matches.iter().map(|found| found.path.clone()).collect();
        let rows = matches.into_iter().map(|found| {
            let name_ranges: Vec<palette::Range> = found
                .name_matches
                .iter()
                .map(|&index| palette::Range {
                    start: index,
                    end: index + 1,
                })
                .collect();
            Row {
                matched: palette::byte_ranges(&found.name, &name_ranges),
                details: (!found.folder.is_empty())
                    .then(|| found.folder.into())
                    .into_iter()
                    .collect(),
                ..Row::new(IconName::File, found.name)
            }
            .item()
        });
        let empty = self.empty_text(cx);
        let this = cx.weak_entity();
        let on_confirm = this.clone();
        // The palette's rounded surface draws the fill.
        let command = tern_ui::surfaces::unfilled(Command::new(&self.state))
            .filterable(false)
            .bordered(false)
            .max_h(tern_ui::surfaces::palette_list_height(window, self.local))
            .placeholder(t.file_picker_placeholder)
            .on_query(move |query, _, cx| {
                let query = query.to_owned();
                let _ = this.update(cx, |this, cx| this.set_query(query, cx));
            })
            .on_confirm(move |index, window, cx| {
                let _ = on_confirm.update(cx, |this, cx| this.confirm(index, window, cx));
            })
            .empty(move |_, _, cx| empty_note(empty.clone(), cx))
            .group(CommandGroup::new().label(target.name).items(rows))
            .when(self.local, |command| {
                command.footer(|_, window, cx| {
                    let t = crate::text::t(cx);
                    #[expect(
                        clippy::expect_used,
                        reason = "enter is a single key with no modifier prefix"
                    )]
                    let enter = Keystroke::parse("enter").expect("valid key");
                    #[expect(
                        clippy::expect_used,
                        reason = "FilePicker is a single ASCII identifier without operators"
                    )]
                    let context =
                        KeyContext::parse(FILE_PICKER_CONTEXT).expect("valid file picker context");
                    let hint = |key, label| h_flex().gap_1().child(key).child(label);
                    h_flex()
                        .w_full()
                        .h(px(tern_ui::surfaces::PALETTE_FOOTER_HEIGHT))
                        .gap_4()
                        .px_3()
                        .border_t_1()
                        .border_color(cx.theme().border)
                        .text_xs()
                        .text_color(cx.theme().muted_foreground)
                        .child(hint(Shortcut(enter), t.open_file))
                        .children(
                            window
                                .highest_precedence_binding_for_action_in_context(
                                    &RevealPickedFile,
                                    context,
                                )
                                .and_then(Shortcut::from_binding)
                                .map(|key| hint(key, t.reveal_in_finder)),
                        )
                })
            });
        toggles(close_on_escape(div()))
            .key_context(FILE_PICKER_CONTEXT)
            .on_action(
                cx.listener(|this, _: &RevealPickedFile, window, cx| this.reveal(window, cx)),
            )
            .child(command)
    }
}

/// Opens `content` as a palette: a quarter of the way down the window,
/// centered on it, over a dimmed window.
fn open_picker<V: Render>(
    content: Entity<V>,
    state: Option<Entity<CommandState>>,
    window: &mut Window,
    cx: &mut App,
) {
    let focus = std::cell::Cell::new(true);
    window.open_dialog(cx, move |dialog, window, cx| {
        if focus.replace(false)
            && let Some(state) = &state
        {
            state.update(cx, |state, cx| state.focus(window, cx));
        }
        tern_ui::surfaces::palette(dialog, window, cx).child(content.clone())
    });
}

/// Opens the command palette over the window, whose shortcuts are bound at `window_focus`.
pub fn open_palette(
    reads: Reads,
    asks: Sends<Ask>,
    window_focus: FocusHandle,
    window: &mut Window,
    cx: &mut App,
) -> Entity<CommandPalette> {
    let palette = cx.new(|cx| CommandPalette::new(reads, asks, window_focus, window, cx));
    let state = palette.read(cx).state.clone();
    open_picker(palette.clone(), Some(state), window, cx);
    palette
}

/// Opens the file picker on `target`, the folder the thread on screen works
/// in, over the window. `local` says the server is on this
/// Mac, so a file can show in Finder.
pub fn open_file_picker(
    asks: Sends<FileAsk>,
    target: Option<PickerTarget>,
    local: bool,
    window: &mut Window,
    cx: &mut App,
) -> Entity<FilePicker> {
    let picker = cx.new(|cx| FilePicker::new(asks, target.clone(), local, window, cx));
    let state = target.map(|_| picker.read(cx).state.clone());
    open_picker(picker.clone(), state, window, cx);
    picker
}

#[cfg(test)]
mod tests {
    use gpui_kit::{AppContext as _, TestAppContext};
    use tern_protocol::project::{EntryKind, ProjectEntry, SearchEntriesResult};
    use tern_ui::Sends;

    use super::{FilePicker, PickerTarget};

    #[gpui_kit::test]
    fn a_picker_whose_files_are_gone_says_so_and_lists_none(cx: &mut TestAppContext) {
        cx.update(gpui_kit::init);
        let (_, cx) = cx.add_window_view(|_, _| gpui_kit::Empty);
        let picker = cx.update(|window, cx| {
            let target = PickerTarget {
                cwd: "/project".into(),
                name: "Project".into(),
            };
            cx.new(|cx| {
                let asks = Sends::new(cx.weak_entity(), window.window_handle(), |ask| ask, {
                    |_: &mut FilePicker, _, _, _| {}
                });
                FilePicker::new(asks, Some(target), false, window, cx)
            })
        });
        let found = || SearchEntriesResult {
            entries: vec![ProjectEntry {
                path: "one.rs".into(),
                kind: EntryKind::File,
                ignored: false,
            }],
            truncated: false,
        };
        picker.update(cx, |picker, cx| {
            picker.receive("/project".into(), String::new(), Ok(found()), cx);
            assert_eq!(picker.matches().len(), 1);
            picker.end("The server was removed.".into(), cx);
            picker.receive("/project".into(), String::new(), Ok(found()), cx);
            assert_eq!(picker.matches().len(), 0);
            assert_eq!(picker.empty_text(cx), "The server was removed.");
        });
    }
}
