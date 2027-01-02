//! The keyboard shortcuts section, as Orca's: a search over the commands,
//! a row per command with its shortcut, and a way back to the defaults. The
//! settings page shows it (`ShortcutsView`) over a [`Host`] that gives it
//! tern's commands and the shortcuts the user changed.
//!
//! Clicking a shortcut records the next keys pressed in its place, before
//! any shortcut runs. Keys another command uses ask first, and replacing
//! takes them from that command.

pub mod keybindings;
#[cfg(feature = "testing")]
pub mod testing;
pub mod text;

use std::rc::Rc;

use gpui_kit::component::button::{Button, ButtonVariants as _};
use gpui_kit::component::input::{Input, InputEvent, InputState};
use gpui_kit::component::*;
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;
use keybindings::{Binding, Command, Group, Keys, Overrides};
use tern_core::Unique;
use tern_l10n::Locale;
use tern_ui::look::{self, Lucide, SETTING_ROW_HEIGHT, SETTING_SHORT_ROW_HEIGHT};

use text::text;

/// What the section reads and changes in the app: the commands tern binds,
/// and the shortcuts the user gave them.
pub trait Host {
    /// Every command tern binds, in the order the section lists them.
    fn commands(&self) -> &'static [Command];
    /// The group the command at `index` of [`Host::commands`] shows under.
    fn group(&self, index: usize) -> Group;
    /// The heading of `group` in `locale`.
    fn group_title(&self, group: Group, locale: Locale) -> &'static str;
    /// The name of the command at `index` of [`Host::commands`] in `locale`,
    /// without the ellipsis its menu item ends with.
    fn label(&self, index: usize, locale: Locale) -> String;
    /// The shortcuts the user changed.
    fn overrides(&self, cx: &App) -> Overrides;
    /// Keeps the user's shortcuts for the next launch, binds them now, and
    /// shows them in the menus.
    fn set(&self, overrides: Overrides, cx: &mut App);
    /// Draws the section again whenever the shortcuts change.
    fn observe(&self, cx: &mut Context<ShortcutsView>) -> Subscription;
}

/// A command as the section lists it: its name and its shortcut now.
pub struct Row {
    pub label: String,
    pub binding: Binding,
    /// The shortcut as written and as shown, for the settings search.
    pub written: String,
    pub shown: String,
}

/// Every command tern binds, in the list's order, with its shortcut now.
pub fn rows(host: &dyn Host, cx: &App) -> Vec<Row> {
    let locale = tern_ui::text::locale(cx);
    let overrides = host.overrides(cx);
    keybindings::resolve(host.commands(), &overrides)
        .into_iter()
        .enumerate()
        .map(|(index, binding)| Row {
            label: host.label(index, locale),
            written: binding.keys.as_ref().map(Keys::unparse).unwrap_or_default(),
            shown: binding.keys.as_ref().map(Keys::symbols).unwrap_or_default(),
            binding,
        })
        .collect()
}

/// The command whose shortcut the user is changing, and how far they got.
struct Recording {
    /// Names it to whoever has the section.
    work: Unique,
    id: &'static str,
    state: RecordState,
}

/// What the user asks by the rows. Whoever has the section says which recording is open from
/// then on ([`ShortcutsView::follow`]).
pub enum RecordingAsk {
    Open(Unique),
    /// This one is over.
    Close(Unique),
}

impl EventEmitter<RecordingAsk> for ShortcutsView {}

enum RecordState {
    /// Waiting for keys.
    Listening,
    /// Waiting for keys again, after keys that cannot be a shortcut.
    Refused(Refusal),
    /// Keys other commands use, waiting for the user to replace them or not.
    Taken(Keys, Vec<&'static str>),
}

#[derive(Clone, Copy)]
enum Refusal {
    /// A key with no ⌘, ⌃ or ⌥, which would take it from typing.
    NeedsModifier,
    /// A key tern cannot bind.
    Unknown,
}

/// The keyboard shortcuts section, which the settings page shows under
/// Help.
pub struct ShortcutsView {
    /// What the section reads from the app.
    app: Rc<dyn Host>,
    /// Takes focus while keys are recorded, so typing goes to no field.
    focus: FocusHandle,
    /// The search over the keyboard shortcuts.
    search: Entity<InputState>,
    /// The rows the settings search found, by index.
    found: Vec<usize>,
    /// The shortcut the user is changing.
    recording: Option<Recording>,
    /// The one the user asked for, until it is open.
    asked: Option<Recording>,
    /// Hears the keys pressed while a shortcut is recorded.
    _recorder: Option<Subscription>,
    _subscriptions: [Subscription; 2],
}

impl ShortcutsView {
    /// The section over `app`, listing every command until the settings
    /// search finds fewer. `focus` takes focus while keys are recorded.
    pub fn new(
        app: Rc<dyn Host>,
        focus: FocusHandle,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        let search = cx.new(|cx| InputState::new(window, cx).placeholder(text(cx).search));
        let typing = cx.subscribe(&search, |_, _, event: &InputEvent, cx| {
            if let InputEvent::Change = event {
                cx.notify();
            }
        });
        Self {
            _subscriptions: [app.observe(cx), typing],
            found: (0..app.commands().len()).collect(),
            app,
            focus,
            search,
            recording: None,
            asked: None,
            _recorder: None,
        }
    }

    /// Every command tern binds, in the list's order, with its shortcut now.
    pub fn rows(&self, cx: &App) -> Vec<Row> {
        rows(&*self.app, cx)
    }

    /// Shows the rows at these indices of [`ShortcutsView::rows`], the ones
    /// the settings search found.
    pub fn set_found(&mut self, found: Vec<usize>) {
        self.found = found;
    }

    /// The search over the shortcuts.
    pub fn search(&self) -> &Entity<InputState> {
        &self.search
    }

    /// Says the search's placeholder in the language the window shows now.
    pub fn relabel(&self, window: &mut Window, cx: &mut App) {
        let placeholder = text(cx).search;
        self.search.update(cx, |search, cx| {
            search.set_placeholder(placeholder, window, cx)
        });
    }

    /// The names of the commands with these ids, joined for a sentence.
    fn names(&self, ids: &[&'static str], locale: Locale) -> String {
        let commands = self.app.commands();
        ids.iter()
            .filter_map(|id| commands.iter().position(|command| command.id == *id))
            .map(|index| self.app.label(index, locale))
            .collect::<Vec<_>>()
            .join(", ")
    }

    /// Asks to record the next keys pressed as the shortcut of the command `id`.
    fn start_recording(&mut self, id: &'static str, window: &mut Window, cx: &mut Context<Self>) {
        // Typing goes to no field while keys are recorded.
        self.focus.focus(window, cx);
        self.ask(id, RecordState::Listening, cx);
    }

    fn ask(&mut self, id: &'static str, state: RecordState, cx: &mut Context<Self>) {
        let work = Unique::fresh();
        self.asked = Some(Recording { work, id, state });
        cx.emit(RecordingAsk::Open(work));
    }

    /// Goes on with the recording that is open by now, and ends any other.
    pub fn follow(&mut self, open: Option<Unique>, cx: &mut Context<Self>) {
        let is_open = |recording: &mut Recording| Some(recording.work) == open;
        if self.recording.take_if(|one| !is_open(one)).is_some() {
            self._recorder = None;
            cx.notify();
        }
        if let Some(recording) = self.asked.take_if(is_open) {
            if matches!(recording.state, RecordState::Listening) {
                self.listen(cx);
            }
            self.recording = Some(recording);
            cx.notify();
        }
    }

    fn listen(&mut self, cx: &mut Context<Self>) {
        let view = cx.entity().downgrade();
        // Heard before any shortcut runs, so ⌘K is recorded, not obeyed.
        self._recorder = Some(cx.intercept_keystrokes(move |event, _, cx| {
            cx.stop_propagation();
            let keystroke = event.keystroke.clone();
            let _ = view.update(cx, |view, cx| view.recorded(&keystroke, cx));
        }));
    }

    /// Stops recording, leaving the shortcut as it was.
    pub fn cancel_recording(&mut self, cx: &mut Context<Self>) {
        self.end_recording(cx);
    }

    /// The recording that was open and is over.
    fn end_recording(&mut self, cx: &mut Context<Self>) -> Option<Recording> {
        let recording = self.recording.take()?;
        self._recorder = None;
        cx.emit(RecordingAsk::Close(recording.work));
        cx.notify();
        Some(recording)
    }

    pub fn is_recording(&self) -> bool {
        self.recording.is_some()
    }

    fn recorded(&mut self, keystroke: &Keystroke, cx: &mut Context<Self>) {
        let Some(recording) = &mut self.recording else {
            return;
        };
        // A modifier on its own waits for its key.
        if keystroke.is_modifier_key() {
            return;
        }
        if keystroke.key == "escape" && keystroke.modifiers == Modifiers::none() {
            self.cancel_recording(cx);
            return;
        }
        let keys = Keys::parse(&keystroke.unparse(OperatingSystem::Mac));
        let keys = match keys {
            Some(keys) if keys.is_assignable() => keys,
            Some(_) => {
                recording.state = RecordState::Refused(Refusal::NeedsModifier);
                cx.notify();
                return;
            }
            None => {
                recording.state = RecordState::Refused(Refusal::Unknown);
                cx.notify();
                return;
            }
        };
        let id = recording.id;
        let mut overrides = self.app.overrides(cx);
        match overrides.assign(self.app.commands(), id, Some(keys.clone()), false) {
            Ok(()) => {
                self.cancel_recording(cx);
                self.app.set(overrides, cx);
            }
            Err(taken) => {
                recording.state = RecordState::Taken(keys, taken);
                self._recorder = None;
                cx.notify();
            }
        }
    }

    /// Gives the command `id` its default back, asking first when another
    /// command has it now.
    fn reset(&mut self, id: &'static str, cx: &mut Context<Self>) {
        self.cancel_recording(cx);
        let commands = self.app.commands();
        let mut overrides = self.app.overrides(cx);
        match overrides.reset(commands, id, false) {
            Ok(()) => self.app.set(overrides, cx),
            Err(taken) => {
                let default = commands
                    .iter()
                    .find(|command| command.id == id)
                    .and_then(Command::default_keys);
                if let Some(keys) = default {
                    self.ask(id, RecordState::Taken(keys, taken), cx);
                }
            }
        }
    }

    /// Gives the keys the user chose to their command, taking them from the
    /// commands that had them.
    fn replace(&mut self, cx: &mut Context<Self>) {
        let Some(Recording {
            work: _,
            id,
            state: RecordState::Taken(keys, _),
        }) = self.end_recording(cx)
        else {
            return;
        };
        let mut overrides = self.app.overrides(cx);
        if overrides
            .assign(self.app.commands(), id, Some(keys), true)
            .is_ok()
        {
            self.app.set(overrides, cx);
        }
        cx.notify();
    }

    fn reset_all(&mut self, cx: &mut Context<Self>) {
        self.cancel_recording(cx);
        let mut overrides = self.app.overrides(cx);
        overrides.reset_all();
        self.app.set(overrides, cx);
    }

    /// The muted heading over a group of shortcuts, as the section list
    /// heads its groups.
    fn group_heading(&self, group: Group, cx: &App) -> AnyElement {
        div()
            .pt_5()
            .pb_1()
            .text_size(px(11.))
            .font_medium()
            .text_color(cx.theme().muted_foreground)
            .child(self.app.group_title(group, tern_ui::text::locale(cx)))
            .into_any_element()
    }

    fn render_shortcut(
        &self,
        index: usize,
        row: &Row,
        bindings: &[Binding],
        cx: &Context<Self>,
    ) -> AnyElement {
        let t = text(cx);
        let theme = cx.theme();
        let id = row.binding.command.id;
        let recording = self
            .recording
            .as_ref()
            .filter(|recording| recording.id == id)
            .map(|recording| &recording.state);
        let listening = matches!(
            recording,
            Some(RecordState::Listening | RecordState::Refused(_))
        );
        // What the row says under its name, and in what color.
        let note: Option<(String, Hsla)> = match recording {
            Some(RecordState::Listening) => {
                Some((t.recording_help.to_owned(), theme.muted_foreground))
            }
            Some(RecordState::Refused(Refusal::NeedsModifier)) => {
                Some((t.needs_modifier.to_owned(), theme.warning))
            }
            Some(RecordState::Refused(Refusal::Unknown)) => {
                Some((t.unknown_key.to_owned(), theme.warning))
            }
            Some(RecordState::Taken(keys, taken)) => Some((
                (t.taken)(
                    &keys.symbols(),
                    &self.names(taken, tern_ui::text::locale(cx)),
                ),
                theme.warning,
            )),
            // Only a settings file changed by hand can leave two commands
            // with the same keys.
            None => row
                .binding
                .keys
                .as_ref()
                .map(|keys| keybindings::conflicts(bindings, id, keys))
                .filter(|taken| !taken.is_empty())
                .map(|taken| {
                    (
                        (t.also_used)(&self.names(&taken, tern_ui::text::locale(cx))),
                        theme.warning,
                    )
                }),
        };
        let taken = matches!(recording, Some(RecordState::Taken(..)));
        let (keys_text, keys_color): (SharedString, Hsla) = match recording {
            Some(RecordState::Taken(keys, _)) => (keys.symbols().into(), theme.warning),
            Some(_) => (t.press_keys.into(), theme.muted_foreground),
            None if row.shown.is_empty() => (t.none.into(), theme.muted_foreground),
            None => (row.shown.clone().into(), theme.foreground),
        };
        let pill = h_flex()
            .id(("shortcut-keys", index))
            .debug_selector(|| format!("shortcut-keys-{index}"))
            .h(px(24.))
            .min_w(px(56.))
            .px_2()
            .justify_center()
            .rounded(theme.radius)
            .border_1()
            .border_color(if listening {
                theme.ring
            } else if taken {
                theme.warning
            } else {
                theme.border
            })
            .text_xs()
            .text_color(keys_color)
            .cursor_pointer()
            .hover(|this| this.bg(look::hover_fill(cx)))
            .child(keys_text)
            .on_click(cx.listener(move |this, _, window, cx| {
                if this
                    .recording
                    .as_ref()
                    .is_some_and(|recording| recording.id == id)
                {
                    this.cancel_recording(cx);
                } else {
                    this.start_recording(id, window, cx);
                }
            }))
            .when(listening, |this| {
                this.on_mouse_down_out(cx.listener(|this, _, _, cx| this.cancel_recording(cx)))
            });
        let controls = if taken {
            h_flex()
                .gap_1()
                .child(
                    Button::new(("shortcut-cancel", index))
                        .ghost()
                        .small()
                        .label(t.cancel)
                        .on_click(cx.listener(|this, _, _, cx| this.cancel_recording(cx))),
                )
                .child(
                    Button::new(("shortcut-replace", index))
                        .outline()
                        .small()
                        .label(t.replace)
                        .on_click(cx.listener(|this, _, _, cx| this.replace(cx))),
                )
                .into_any_element()
        } else if row.binding.changed {
            look::icon_button(("shortcut-reset", index), Lucide::RotateCcw, t.reset)
                .on_click(cx.listener(move |this, _, _, cx| this.reset(id, cx)))
                .into_any_element()
        } else {
            div().into_any_element()
        };
        h_flex()
            .w_full()
            .min_h(px(if note.is_some() {
                SETTING_ROW_HEIGHT
            } else {
                SETTING_SHORT_ROW_HEIGHT
            }))
            .gap_6()
            .py_2()
            .border_b_1()
            .border_color(theme.border)
            .child(
                v_flex()
                    .flex_1()
                    .min_w_0()
                    .gap_0p5()
                    .child(
                        h_flex()
                            .gap_2()
                            .child(div().text_sm().font_medium().child(row.label.clone()))
                            .when(row.binding.changed, |this| {
                                this.child(
                                    div()
                                        .flex_none()
                                        .px_1p5()
                                        .rounded_full()
                                        .bg(theme.muted)
                                        .text_size(px(11.))
                                        .text_color(theme.muted_foreground)
                                        .child(t.modified),
                                )
                            }),
                    )
                    .children(
                        note.map(|(text, color)| div().text_xs().text_color(color).child(text)),
                    ),
            )
            .child(h_flex().flex_none().gap_2().child(controls).child(pill))
            .into_any_element()
    }
}

impl Render for ShortcutsView {
    /// The section's search, its rows under their groups, and Reset All.
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let t = text(cx);
        let theme = cx.theme();
        let rows = self.rows(cx);
        let query = self.search.read(cx).value().to_string();
        let changed = !self.app.overrides(cx).is_empty();
        let shown: Vec<usize> = self
            .found
            .iter()
            .copied()
            .filter(|index| {
                rows.get(*index)
                    .is_some_and(|row| keybindings::matches(&query, &row.label, &row.binding))
            })
            .collect();
        let bindings: Vec<Binding> = rows.iter().map(|row| row.binding.clone()).collect();
        let mut list = Vec::new();
        let mut group = None;
        for index in shown {
            let this_group = self.app.group(index);
            if group != Some(this_group) {
                group = Some(this_group);
                list.push(self.group_heading(this_group, cx));
            }
            list.push(self.render_shortcut(index, &rows[index], &bindings, cx));
        }
        let empty = list.is_empty();
        v_flex()
            .w_full()
            .child(
                h_flex()
                    .w_full()
                    .gap_2()
                    .py_3()
                    .border_b_1()
                    .border_color(theme.border)
                    .child(
                        div().flex_1().min_w_0().child(
                            Input::new(&self.search)
                                .small()
                                .cleanable(true)
                                .prefix(Icon::new(IconName::Search).size_3p5()),
                        ),
                    )
                    .child(
                        Button::new("reset-all-shortcuts")
                            .outline()
                            .small()
                            .label(t.reset_all)
                            .disabled(!changed)
                            .on_click(cx.listener(|this, _, _, cx| this.reset_all(cx))),
                    ),
            )
            .children(list)
            .when(empty, |this| {
                this.child(
                    div()
                        .pt_4()
                        .text_sm()
                        .text_color(theme.muted_foreground)
                        .child((t.no_shortcuts_found)(query.trim())),
                )
            })
    }
}
