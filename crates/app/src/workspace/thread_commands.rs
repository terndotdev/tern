//! The commands for the thread on screen: what changes it, what its composer
//! picks, and what opens beside it.
//!
//! They rest while a page or the settings cover that thread, since nothing on
//! screen would say what they did. One list says which they are, and all that
//! offers a command goes by it. Nothing hears a command that rests
//! ([`Workspace::hear_thread_commands`]), by which macOS turns its menu item
//! off. The menus that tern draws elsewhere turn it off themselves, the
//! palette leaves it out, and its shortcut goes no further
//! ([`Workspace::keep_resting_key`]).
//!
//! A command that means something beside a page stays out of the list: a new
//! thread, the way to another thread or page, Find, and Undo, which takes back
//! what the sidebar did too.

use super::*;

#[cfg(test)]
mod tests;

/// A command, and what it does.
struct ThreadCommand {
    action: fn() -> Box<dyn Action>,
    run: fn(&mut Workspace, &mut Window, &mut Context<Workspace>),
}

macro_rules! command {
    ($action:expr, $run:expr) => {
        ThreadCommand {
            action: || Box::new($action),
            run: $run,
        }
    };
}

static COMMANDS: &[ThreadCommand] = &[
    // The thread itself.
    command!(TogglePin, |this, _, cx| this.toggle_pin(cx)),
    command!(ToggleSettle, |this, _, cx| this.toggle_settle(cx)),
    command!(RegenerateTitle, |this, _, cx| {
        if let Some(thread) = this.state.selected().cloned() {
            let origin = Origin::Conversation;
            this.take(Input::RegenerateTitle { thread, origin }, cx);
        }
    }),
    command!(SteerQueued, |this, _, cx| {
        this.thread_view.update(cx, |view, cx| view.steer_next(cx))
    }),
    command!(StashChanges, |this, window, cx| this.ask_stash(window, cx)),
    command!(CopyPullRequestNumber, |this, _, cx| {
        this.copy_pull_request_number(cx)
    }),
    // What its composer picks.
    command!(ToggleModelPicker, |this, window, cx| {
        this.toggle_picker(Picker::Model, window, cx)
    }),
    command!(ToggleModePicker, |this, window, cx| {
        this.toggle_picker(Picker::Mode, window, cx)
    }),
    command!(ToggleWorkspacePicker, |this, window, cx| {
        this.toggle_picker(Picker::Workspace, window, cx)
    }),
    command!(ToggleBranchPicker, |this, window, cx| {
        this.toggle_branch_picker(window, cx)
    }),
    command!(UsePreviousWorktree, |this, _, cx| {
        this.use_previous_worktree(cx)
    }),
    // What opens beside it. A picked file opens there too.
    command!(ToggleFilePicker, |this, window, cx| {
        this.open_file_picker(window, cx)
    }),
    command!(ToggleChanges, |this, _, cx| this.toggle_changes(cx)),
    command!(ToggleProjectSearch, |this, window, cx| {
        this.toggle_project_search(window, cx)
    }),
    command!(TogglePullRequest, |this, window, cx| {
        this.toggle_pull_request(window, cx)
    }),
    command!(ToggleSourceControl, |this, _, cx| {
        this.toggle_source_control(cx)
    }),
    command!(ToggleDocker, |this, _, cx| this.toggle_docker(cx)),
    command!(ToggleDevices, |this, window, cx| {
        this.toggle_devices(window, cx)
    }),
    #[cfg(target_os = "macos")]
    command!(
        tern_devices_view::mac_app_panel::ToggleMacApp,
        |this, window, cx| this.toggle_mac_app(window, cx)
    ),
    // The player is over the conversation, unlike a screen's own window.
    command!(FloatScreen, |this, _, cx| this.float_screen(cx)),
    command!(ToggleThreadPanel, |this, _, cx| this
        .toggle_thread_panel(cx)),
    command!(ToggleTerminal, |this, window, cx| {
        this.toggle_terminal(window, cx)
    }),
];

/// The commands that work on the terminal with focus, or else on the drawer. A
/// terminal in the panel hears them itself, as the panel can show beside a page
/// ([`Workspace::hear_terminal_commands`]).
static TERMINAL_COMMANDS: &[ThreadCommand] = &[
    command!(NewTerminal, |this, window, cx| {
        this.new_terminal_here(window, cx)
    }),
    command!(CloseTerminal, |this, window, cx| {
        this.close_active_terminal(window, cx)
    }),
    command!(NextTerminal, |this, window, cx| {
        this.step_terminal(1, window, cx)
    }),
    command!(PreviousTerminal, |this, window, cx| {
        this.step_terminal(-1, window, cx)
    }),
];

fn hear<E: InteractiveElement>(
    element: E,
    commands: &'static [ThreadCommand],
    cx: &mut Context<Workspace>,
) -> E {
    commands.iter().fold(element, |element, command| {
        let run = command.run;
        let listener = cx.listener(move |this, _: &dyn Action, window, cx| run(this, window, cx));
        element.on_boxed_action((command.action)().as_ref(), listener)
    })
}

/// Whether `action` is one of the commands for the thread on screen.
pub(super) fn is_for_thread(action: &dyn Action) -> bool {
    COMMANDS
        .iter()
        .chain(TERMINAL_COMMANDS)
        .any(|command| (command.action)().partial_eq(action))
}

impl Workspace {
    /// Whether a page or the settings have the place of the thread on screen.
    pub(super) fn covers_thread(&self) -> bool {
        self.settings.is_some() || self.page_shows()
    }

    /// Whether `action` does nothing now, as the thread it is for is covered.
    pub(super) fn rests(&self, action: &dyn Action) -> bool {
        self.covers_thread() && is_for_thread(action)
    }

    /// Has the window hear the thread's commands, unless they rest.
    pub(super) fn hear_thread_commands<E: InteractiveElement>(
        &self,
        window: E,
        cx: &mut Context<Self>,
    ) -> E {
        if self.covers_thread() {
            return window;
        }
        hear(hear(window, COMMANDS, cx), TERMINAL_COMMANDS, cx)
    }

    /// Has a terminal in the panel hear the commands of terminals.
    pub(super) fn hear_terminal_commands<E: InteractiveElement>(
        terminal: E,
        cx: &mut Context<Self>,
    ) -> E {
        hear(terminal, TERMINAL_COMMANDS, cx)
    }

    /// Stops the shortcut of a command that rests. Nothing heard it, and it
    /// would go on to the field with focus, where a key such as Option-S types
    /// a character.
    pub(super) fn keep_resting_key(
        &self,
        event: &KeyDownEvent,
        window: &Window,
        cx: &mut Context<Self>,
    ) {
        // A character typed with AltGr is not a shortcut in a field.
        if !self.covers_thread() || event.prefer_character_input {
            return;
        }
        let (bindings, _) = cx.key_bindings().borrow().bindings_for_input(
            std::slice::from_ref(&event.keystroke),
            &window.context_stack(),
        );
        if bindings
            .first()
            .is_some_and(|binding| self.rests(binding.action()))
        {
            cx.stop_propagation();
        }
    }
}
