//! The command palette and the file picker: quick pickers that open near the
//! top of the window, filter as the user types, and close with Esc.
//!
//! They open over a window that implements [`Host`]: the app's workspace,
//! which lists the commands and the threads and does what a row says.

mod shortcut;

use std::ops::Range;
use std::path::Path;

use gpui_kit::base::IndexPath;
use gpui_kit::base::actions::Cancel;
use gpui_kit::component::command::{Command, CommandGroup, CommandItem, CommandState};
use gpui_kit::component::*;
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;
use jiff::Timestamp;
use shortcut::Shortcut;
use tern_backend::Backend;
use tern_core::Shell;
use tern_core::file_picker::{self, FileMatch};
use tern_protocol::ids::{ProjectId, ThreadId};
use tern_protocol::project::{ProjectEntry, SearchEntriesResult};
use tern_protocol::shell::{ProjectShell, ThreadShell};
use tern_search::palette::{self, Candidate, Listed, Section, Subject, ThreadSubject};
use tern_sidebar_interface::jump_action;

use crate::text::t;
use crate::{RevealPickedFile, ToggleCommandPalette, ToggleFilePicker};

/// The file picker's key context, where Command-Return reveals a file.
pub const FILE_PICKER_CONTEXT: &str = "FilePicker";

/// What the palette and the file picker ask of the window they open over.
pub trait Host: Sized + 'static {
    /// The commands that do something for what is on screen, in the menu
    /// bar's order.
    fn palette_commands(&self, cx: &App) -> Vec<PaletteCommand>;
    /// The shell of the server on screen.
    fn palette_shell(&self) -> &Shell;
    /// The projects it can open a new thread in.
    fn palette_projects(&self) -> Vec<&ProjectShell> {
        self.palette_shell().projects.iter().collect()
    }
    /// Every thread, in the sidebar's order with every shelf and group open.
    fn palette_threads(&self, cx: &App) -> Vec<&ThreadShell>;

    fn palette_branch<'a>(&'a self, thread: &'a ThreadShell) -> Option<&'a str> {
        thread.branch.as_deref()
    }
    /// The threads the sidebar lists first, in its order, which the jump
    /// shortcuts open.
    fn jump_threads(&self, cx: &App) -> Vec<ThreadId>;
    /// The thread on screen.
    fn palette_selected(&self) -> Option<&ThreadId>;
    /// Where the window's shortcuts are bound.
    fn palette_focus(&self) -> &FocusHandle;
    /// The backend of the server on screen.
    fn palette_backend(&self) -> Option<&Backend>;
    /// Opens a thread chosen in the palette, telling the server the query
    /// that picked it.
    fn open_picked_thread(&mut self, thread: ThreadId, query: &str, cx: &mut Context<Self>);
    /// Opens a new thread in a project chosen in the palette.
    fn open_picked_project(&mut self, project: ProjectId, cx: &mut Context<Self>);
    /// Opens the command palette.
    fn open_palette(&mut self, window: &mut Window, cx: &mut Context<Self>);
    /// Opens the file picker.
    fn open_file_picker(&mut self, window: &mut Window, cx: &mut Context<Self>);
}

/// What a row of the command palette does.
#[derive(Debug, Clone, PartialEq)]
enum Key {
    /// The command at this place in [`Host::palette_commands`].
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

/// A row as drawn: owned, since its element is built after the workspace is
/// read.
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
pub struct CommandPalette<H: Host> {
    workspace: WeakEntity<H>,
    state: Entity<CommandState>,
    query: SharedString,
    /// What each listed row does, by section and row, as drawn last.
    shown: Vec<Vec<Key>>,
}

impl<H: Host> CommandPalette<H> {
    fn new(workspace: WeakEntity<H>, window: &mut Window, cx: &mut Context<Self>) -> Self {
        if let Some(owner) = workspace.upgrade() {
            cx.observe(&owner, |_, _, cx| cx.notify()).detach();
        }
        Self {
            workspace,
            state: cx.new(|cx| CommandState::new(window, cx)),
            query: SharedString::default(),
            shown: Vec::new(),
        }
    }

    /// Does what the row at `index` says, once the palette has closed.
    fn confirm(&mut self, index: IndexPath, window: &mut Window, cx: &mut Context<Self>) {
        let Some(key) = self
            .shown
            .get(index.section)
            .and_then(|rows| rows.get(index.row))
            .cloned()
        else {
            return;
        };
        window.close_dialog(cx);
        let query = self.query.to_string();
        let _ = self.workspace.update(cx, |workspace, cx| match key {
            Key::Command(index) => {
                let Some(command) = workspace.palette_commands(cx).into_iter().nth(index) else {
                    return;
                };
                // Focus is back where it was. When that was nowhere, or on
                // what is no longer drawn, the workspace takes it to hear the
                // command.
                let host = workspace.palette_focus();
                if !host.contains_focused(window, cx) {
                    window.focus(host, cx);
                }
                window.dispatch_action(command.action, cx);
            }
            Key::Thread(thread) => workspace.open_picked_thread(thread, &query, cx),
            Key::Project(project) => workspace.open_picked_project(project, cx),
        });
    }

    /// The rows for the query, by section, and what each does.
    fn rows(&self, window: &Window, cx: &App) -> Vec<(Section, Vec<(Key, Row)>)> {
        let Some(workspace) = self.workspace.upgrade() else {
            return Vec::new();
        };
        let workspace = workspace.read(cx);
        let t = t(cx);
        let now = Timestamp::now();
        let shell = workspace.palette_shell();
        let commands = workspace.palette_commands(cx);
        let focus = workspace.palette_focus();
        let shortcut = |action: &dyn Action| {
            window
                .highest_precedence_binding_for_action_in(action, focus)
                .or_else(|| window.highest_precedence_binding_for_action(action))
                .and_then(Shortcut::from_binding)
        };
        let project_title = |id: &ProjectId| {
            shell
                .projects
                .iter()
                .find(|project| &project.id == id)
                .map(|project| project.title.as_str())
        };
        let threads = workspace.palette_threads(cx);
        let jumps = workspace.jump_threads(cx);
        let sections = palette::search(
            &self.query,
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
                .map(|thread| {
                    let subject = ThreadSubject {
                        branch: workspace.palette_branch(thread),
                        ..ThreadSubject::new(thread, project_title(&thread.project_id))
                    };
                    let open = workspace.palette_selected() == Some(&thread.id);
                    candidate(
                        Key::Thread(thread.id.clone()),
                        Subject::Thread(subject),
                        open,
                    )
                })
                .collect(),
            workspace
                .palette_projects()
                .into_iter()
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
        sections
            .into_iter()
            .map(|(section, listed)| {
                let rows = listed
                    .into_iter()
                    .filter_map(|Listed { key, ranges }| {
                        let row = match &key {
                            Key::Command(index) => {
                                let command = commands.get(*index)?;
                                Row {
                                    matched: palette::byte_ranges(&command.label, &ranges),
                                    shortcut: shortcut(command.action.as_ref()),
                                    checked: command.checked,
                                    ..Row::new(IconName::ChevronRight, command.label.clone())
                                }
                            }
                            Key::Thread(id) => {
                                let thread = threads.iter().find(|thread| &thread.id == id)?;
                                let mut details: Vec<SharedString> =
                                    project_title(&thread.project_id)
                                        .map(|title| title.to_owned().into())
                                        .into_iter()
                                        .chain(
                                            workspace
                                                .palette_branch(thread)
                                                .map(|branch| branch.to_owned().into()),
                                        )
                                        .collect();
                                if workspace.palette_selected() == Some(id) {
                                    details.push(t.current_thread.into());
                                }
                                let jump = jumps.iter().position(|jump| jump == id);
                                Row {
                                    matched: palette::byte_ranges(&thread.title, &ranges),
                                    details,
                                    shortcut: jump
                                        .and_then(jump_action)
                                        .and_then(|action| shortcut(action.as_ref())),
                                    ..Row::new(IconName::Bot, thread.title.clone())
                                }
                            }
                            Key::Project(id) => {
                                let project =
                                    shell.projects.iter().find(|project| &project.id == id)?;
                                let root = file_picker::shorten_folder(
                                    &project.workspace_root,
                                    file_picker::FOLDER_MAX_CHARS,
                                );
                                Row {
                                    matched: palette::byte_ranges(&project.title, &ranges),
                                    details: vec![root.into()],
                                    ..Row::new(IconName::Folder, project.title.clone())
                                }
                            }
                        };
                        Some((key, row))
                    })
                    .collect();
                (section, rows)
            })
            .collect()
    }
}

impl<H: Host> Render for CommandPalette<H> {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let list_height = tern_ui::surfaces::palette_list_height(window, false);
        let t = t(cx);
        let sections = self.rows(window, cx);
        self.shown = sections
            .iter()
            .map(|(_, rows)| rows.iter().map(|(key, _)| key.clone()).collect())
            .collect();
        let groups = sections.into_iter().map(|(section, rows)| {
            let label = match section {
                Section::Actions => t.palette_actions,
                Section::RecentThreads => t.palette_recent_threads,
                Section::Threads => t.palette_threads,
                Section::Projects => t.palette_projects,
            };
            CommandGroup::new()
                .label(label)
                .items(rows.into_iter().map(|(_, row)| row.item()))
        });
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
        let workspace = self.workspace.clone();
        // Its shortcut does what its row does, and nothing while it has none.
        let offers_files = workspace.upgrade().is_some_and(|workspace| {
            let commands = workspace.read(cx).palette_commands(cx);
            commands
                .iter()
                .any(|command| command.action.partial_eq(&ToggleFilePicker))
        });
        close_on_escape(div())
            .on_action(|_: &ToggleCommandPalette, window, cx| window.close_dialog(cx))
            .when(offers_files, |this| {
                this.on_action(move |_: &ToggleFilePicker, window, cx| {
                    window.close_dialog(cx);
                    let _ = workspace
                        .update(cx, |workspace, cx| workspace.open_file_picker(window, cx));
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

/// The folder whose files the picker searches.
#[derive(Debug, Clone)]
pub struct PickerTarget {
    pub cwd: String,
    /// The project's name, over the list.
    pub name: String,
}

/// The file picker: the files of the thread on screen, searched on the server.
pub struct FilePicker<H: Host> {
    workspace: WeakEntity<H>,
    backend: Backend,
    target: Option<PickerTarget>,
    /// Whether the server is on this Mac, so a file can show in Finder.
    local: bool,
    state: Entity<CommandState>,
    query: String,
    /// The query last sent to the server.
    asked: Option<String>,
    /// The server's latest answer, with the query it answers.
    answer: Option<(String, Result<Vec<ProjectEntry>, String>)>,
    /// The paths listed, as drawn last.
    shown: Vec<String>,
    /// Waits for typing to pause before searching.
    _wait: Option<Task<()>>,
}

impl<H: Host> FilePicker<H> {
    fn new(
        workspace: WeakEntity<H>,
        backend: Backend,
        target: Option<PickerTarget>,
        local: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        let mut this = Self {
            workspace,
            backend,
            target,
            local,
            state: cx.new(|cx| CommandState::new(window, cx)),
            query: String::new(),
            asked: None,
            answer: None,
            shown: Vec::new(),
            _wait: None,
        };
        // The first files come at once, without waiting for typing.
        this.ask();
        this
    }

    /// Asks the server for the files that match the query, unless it was the
    /// one asked last.
    fn ask(&mut self) {
        let Some(target) = &self.target else {
            return;
        };
        let query = file_picker::server_query(&self.query);
        if self.asked.as_ref() != Some(&query) {
            self.asked = Some(query.clone());
            self.backend.search_entries(target.cwd.clone(), query);
        }
    }

    fn set_query(&mut self, query: String, cx: &mut Context<Self>) {
        self.query = query;
        self._wait = Some(cx.spawn(async move |this, cx| {
            cx.background_executor()
                .timer(std::time::Duration::from_millis(file_picker::DEBOUNCE_MS))
                .await;
            let _ = this.update(cx, |this, _| this.ask());
        }));
        cx.notify();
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
    fn path_at(&self, index: IndexPath) -> Option<(String, String)> {
        let target = self.target.as_ref()?;
        let path = self.shown.get(index.row)?;
        let absolute = tern_core::paths::join(&target.cwd, path);
        Some((target.cwd.clone(), absolute))
    }

    /// Opens the file at `index` in the panel beside the conversation.
    fn confirm(&mut self, index: IndexPath, window: &mut Window, cx: &mut Context<Self>) {
        let Some((cwd, path)) = self.path_at(index) else {
            return;
        };
        window.close_dialog(cx);
        let _ = self.workspace.update(cx, |workspace, _| {
            if let Some(backend) = workspace.palette_backend() {
                backend.read_file(cwd, path, None);
            }
        });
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
        let Some((_, path)) = self.path_at(index) else {
            return;
        };
        window.close_dialog(cx);
        cx.reveal_path(Path::new(&path));
    }

    /// What the list shows now: the latest answer, narrowed to the query
    /// typed since.
    fn matches(&self) -> Vec<FileMatch> {
        let Some((query, Ok(entries))) = &self.answer else {
            return Vec::new();
        };
        let fresh = *query == file_picker::server_query(&self.query);
        file_picker::matches(entries, &self.query, fresh)
    }

    /// Why the list is empty.
    fn empty_text(&self, cx: &App) -> SharedString {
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

impl<H: Host> Render for FilePicker<H> {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let t = t(cx);
        let toggles = |element: Div| {
            let workspace = self.workspace.clone();
            element
                .on_action(|_: &ToggleFilePicker, window, cx| window.close_dialog(cx))
                .on_action(move |_: &ToggleCommandPalette, window, cx| {
                    window.close_dialog(cx);
                    let _ =
                        workspace.update(cx, |workspace, cx| workspace.open_palette(window, cx));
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

/// Opens the command palette over the window of `workspace`.
pub fn open_palette<H: Host>(workspace: WeakEntity<H>, window: &mut Window, cx: &mut App) {
    let palette = cx.new(|cx| CommandPalette::new(workspace, window, cx));
    let state = palette.read(cx).state.clone();
    open_picker(palette, Some(state), window, cx);
}

/// Opens the file picker on `target`, the folder the thread on screen works
/// in, over the window of `workspace`. `local` says the server is on this
/// Mac, so a file can show in Finder.
pub fn open_file_picker<H: Host>(
    workspace: WeakEntity<H>,
    backend: Backend,
    target: Option<PickerTarget>,
    local: bool,
    window: &mut Window,
    cx: &mut App,
) -> Entity<FilePicker<H>> {
    let picker =
        cx.new(|cx| FilePicker::new(workspace, backend, target.clone(), local, window, cx));
    let state = target.map(|_| picker.read(cx).state.clone());
    open_picker(picker.clone(), state, window, cx);
    picker
}
