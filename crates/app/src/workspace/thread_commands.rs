//! The commands for the thread on screen: what changes it, what its composer
//! picks, and what opens beside it.

use super::*;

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
        if let Some(thread) = this.selected.clone() {
            this.regenerate_title(thread, cx);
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

/// The commands that work on the terminal with focus, or else on the drawer.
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

impl Workspace {
    /// Has the window hear the thread's commands.
    pub(super) fn hear_thread_commands<E: InteractiveElement>(
        window: E,
        cx: &mut Context<Self>,
    ) -> E {
        hear(hear(window, COMMANDS, cx), TERMINAL_COMMANDS, cx)
    }
}
