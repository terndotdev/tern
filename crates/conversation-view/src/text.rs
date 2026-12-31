//! The conversation's text, in English and Korean: the rows and their
//! actions, the menus of its messages, links, commands and images, the image
//! viewer, code blocks, MCP sign-ins, rewinds, the context meter, a sent
//! message's sender and steer mark, approvals and questions, the file
//! panel, the find bar, and the notice that a file could not open. `docs/l10n.md`
//! governs how it reads.

use gpui_kit::App;
use tern_conversation::side_chat::Blocked;
use tern_l10n::{Locale, by_platform, mac_or};

/// The conversation's text in the language the window shows.
pub fn t(cx: &App) -> &'static Text {
    tern_ui::text::pick(cx, &EN, &KO)
}

/// The conversation's text in `locale`.
pub fn text(locale: Locale) -> &'static Text {
    tern_l10n::pick(locale, &EN, &KO)
}

pub struct Text {
    // The menus of the conversation, its links, its commands and its images.
    pub copy_as_markdown: &'static str,
    pub copy_selection: &'static str,
    pub rewind_ellipsis: &'static str,
    /// Search shows this word too, from `tern_search_view::text`.
    pub link_open_in_tern: &'static str,
    pub link_open_in_finder: &'static str,
    pub link_open_in_browser: &'static str,
    pub copy_link: &'static str,
    /// A link to a thread, which opens it in place of this one.
    pub link_open_thread: &'static str,
    /// A thread link whose thread no server tern follows lists.
    pub thread_link_not_found: &'static str,
    /// Search shows this word too, from `tern_search_view::text`.
    pub copy_relative_path: &'static str,
    pub copy_command: &'static str,
    pub copy_output: &'static str,
    /// Other features show this word too, from the app's `l10n`.
    pub copy_path: &'static str,
    /// Other features show this word too, from the app's `l10n`.
    pub reveal_in_finder: &'static str,

    // The file panel and its menu.
    pub file_line: fn(u32) -> String,
    pub file_line_cut_short: fn(u32) -> String,
    pub cut_short: &'static str,
    /// Search shows this word too, from `tern_search_view::text`.
    pub copy_path_with_line: &'static str,
    pub open_with_default_app: &'static str,
    /// Other features show this word too, from the app's `l10n`.
    pub select_all: &'static str,
    pub show_source: &'static str,
    pub show_preview: &'static str,
    pub picture_cut_short: &'static str,
    pub picture_too_large: &'static str,
    pub picture_broken: &'static str,
    pub drawing_diagram: &'static str,
    /// The tooltip of a chat diagram's button while its code shows.
    pub show_diagram: &'static str,
    /// The tooltip of a chat diagram's button while the diagram shows.
    pub show_diagram_code: &'static str,
    /// Beside a chat diagram's code, and in the image viewer, when the diagram
    /// cannot be drawn.
    pub diagram_not_drawn: &'static str,
    /// The tooltip of a diagram, which opens the image viewer on a click.
    pub enlarge_diagram: &'static str,
    /// What a diagram is called in the image viewer, and as a file.
    pub diagram: &'static str,
    pub show_markdown_source: &'static str,
    pub show_rendered_markdown: &'static str,
    /// The tooltip of an HTML file's button that opens it in a browser tab.
    pub open_in_browser_tab: &'static str,
    pub enable_word_wrap: &'static str,
    pub disable_word_wrap: &'static str,
    pub copy_contents: &'static str,
    pub save_file: &'static str,
    /// An edit the server would not write, with its reason.
    pub could_not_save_changes: fn(&str, &str) -> String,
    /// Why the server would not write an edit.
    pub save_refused_folder: &'static str,
    pub save_refused_link: &'static str,
    pub save_refused_write: &'static str,
    /// A copy of the file the user chose to save on this Mac.
    pub could_not_save_file: fn(&str, &str) -> String,
    /// The shortcut that saves the file's edits, with auto save off or on.
    pub menu_save_changes: &'static str,
    /// The question before edits not saved would go, about one file by its
    /// name or about this many.
    pub unsaved_one_title: fn(&str) -> String,
    pub unsaved_many_title: fn(usize) -> String,
    pub unsaved_body: &'static str,
    pub save: &'static str,
    pub dont_save: &'static str,
    /// A file with edits not saved that changed on disk since, by its name,
    /// and the two ways out.
    pub changed_on_disk: fn(&str) -> String,
    pub overwrite_file: &'static str,
    pub reload_file: &'static str,
    /// The files, by their names, whose last edits were not written before the connection of
    /// a removed server ended, how long tern keeps them and how to have them saved. True with
    /// auto save on, which writes them as the window goes to the server again, and with it off.
    pub not_saved_before_disconnect: fn(&[&str]) -> String,
    /// The tooltip of Reload, since the line does not say that it costs the
    /// edits.
    pub reload_file_help: &'static str,
    /// The button that reads the file again, and while it does.
    pub refresh_file: &'static str,
    pub refreshing_file: &'static str,
    /// The shortcut that does the same.
    pub menu_refresh_file: &'static str,
    /// The file could not be read again, with its name and why.
    pub could_not_refresh_file: fn(&str, &str) -> String,
    pub refresh_server_away: &'static str,
    /// Opening the file in an editor on the server's machine, as upstream's
    /// `OpenInPicker`, with the editor's name.
    pub open_in_editor: fn(&str) -> String,
    pub choose_editor: &'static str,
    /// The file manager, where the window is not on macOS, whose is Finder.
    pub file_explorer: &'static str,
    pub files_app: &'static str,
    /// Why the server could not open the editor, with its name and, for
    /// the command it looked for, that command.
    pub editor_not_found: fn(&str, &str) -> String,
    pub editor_unsupported: fn(&str) -> String,
    pub editor_bad_path: fn(&str) -> String,
    pub editor_target_missing: fn(&str) -> String,
    /// The editor could not start, with the reason.
    pub editor_failed: fn(&str, &str) -> String,

    // The notice that a file could not open.
    pub could_not_open_file: fn(&str) -> String,
    pub dismiss_notice: &'static str,
    pub outside_on_remote: &'static str,
    pub not_a_file: &'static str,
    pub not_text: &'static str,
    pub unreadable: &'static str,

    // The conversation.
    pub start_thread_in: fn(&str) -> String,
    /// A new thread without a project, and where it works.
    pub start_thread_without_project: &'static str,
    pub no_project_folder: &'static str,
    /// A new subagent's empty conversation, with the title of the thread
    /// it starts from.
    pub start_subagent_of: fn(&str) -> String,
    /// Why a new subagent's first message cannot carry files.
    pub subagent_without_attachments: &'static str,
    pub thread_not_loaded: &'static str,
    pub no_messages_yet: &'static str,
    pub loading_earlier: &'static str,
    pub earlier_retry: &'static str,
    pub earlier_failed: fn(&str) -> String,

    // Side chats, opened with `/side` or `/btw` beside the thread.
    pub side_chat: &'static str,
    pub delete_side_chat: &'static str,
    pub close_side_chat: &'static str,
    pub side_chat_deleted: &'static str,
    pub delete_side_chat_title: &'static str,
    pub delete_side_chat_body: fn(&str) -> String,
    pub side_chat_in_side_chat: &'static str,
    pub side_chat_in_subagent: &'static str,
    pub side_chat_before_first_message: &'static str,
    pub side_chat_not_ready: &'static str,
    pub side_chat_unsupported: &'static str,
    pub side_chat_already_starting: &'static str,
    pub side_chat_not_started: &'static str,
    pub side_chat_not_queued: &'static str,
    pub working: &'static str,
    pub stopping: &'static str,
    pub attached: fn(&str) -> String,
    pub rewind_tooltip: &'static str,
    /// Other features show this word too, from the app's `l10n`.
    pub copy: &'static str,
    pub copy_tooltip: &'static str,
    pub fork: &'static str,
    pub fork_tooltip: &'static str,
    pub plan: &'static str,

    // Find in the conversation.
    /// The find bar's placeholder.
    pub find_in_thread: &'static str,
    /// The menu item and the shortcut that open find.
    pub menu_find_in_thread: &'static str,
    pub find_previous: &'static str,
    pub find_next: &'static str,
    pub find_close: &'static str,
    /// While the older pages load and nothing is found yet.
    pub find_searching: &'static str,
    pub loading_output: &'static str,
    pub mcp_app_note: &'static str,
    /// The turn under way, with how long it has worked: "Working for 12s".
    pub working_for: fn(&str) -> String,
    /// How many steps of a group failed, beside its summary.
    pub steps_failed: fn(usize) -> String,
    /// An image's right-click menu, as Orca's image menus name its items.
    pub image_view_larger: &'static str,
    pub image_copy: &'static str,
    pub image_save: &'static str,
    pub image_copy_address: &'static str,
    pub image_open_in_preview: &'static str,
    pub image_open_failed: &'static str,
    pub browser_open_failed: &'static str,
    /// The image viewer's controls.
    pub image_close: &'static str,
    pub image_previous: &'static str,
    pub image_next: &'static str,
    /// The image viewer, when the image it shows does not load.
    pub image_unavailable: &'static str,
    pub mcp_sign_in: &'static str,
    /// A sign-in notice, around the server's name, for each state.
    pub mcp_needs_sign_in: (&'static str, &'static str),
    pub mcp_signing_in: (&'static str, &'static str),
    pub mcp_signed_in: (&'static str, &'static str),
    pub mcp_sign_in_failed: (&'static str, &'static str),
    pub mcp_sign_in_title: fn(&str) -> String,
    pub mcp_sign_in_help: &'static str,
    pub mcp_sign_in_starting: &'static str,
    pub mcp_open_sign_in_page: &'static str,
    pub mcp_copy_sign_in_link: &'static str,
    pub mcp_callback_label: &'static str,
    pub mcp_finish_sign_in: &'static str,
    pub mcp_try_again: &'static str,
    /// On a notice that an MCP server failed to start: hides notices like it.
    pub mcp_notice_mute: &'static str,
    pub mcp_notice_mute_title: fn(&str) -> String,
    /// On the notice that a server restart cancelled a turn: continues it.
    pub restart_retry: &'static str,
    pub restart_retrying: &'static str,
    pub restart_retry_title: &'static str,
    pub loading: &'static str,
    pub rendering_preview: &'static str,
    pub stop_before_rewinding: &'static str,
    pub rewind_title: &'static str,
    pub rewind_body: &'static str,
    pub rewind_conversation_and_files: &'static str,
    pub rewind_conversation: &'static str,
    pub nothing_to_rewind: &'static str,
    /// What a turn changed in the files, after its last row.
    pub show_changes_tooltip: &'static str,
    pub files_changed: fn(u64) -> String,
    /// An approval's menu of its other choices.
    pub more: &'static str,
    /// Other features show this word too, from the app's `l10n`.
    pub show_less: &'static str,
    /// Other features show this word too, from the app's `l10n`.
    pub cancel: &'static str,
    pub delete: &'static str,

    // The thread panel's context usage.
    pub context_label: fn(&str, &str, u32) -> String,
    pub context_input: &'static str,
    pub context_cached_input: &'static str,
    pub context_output: &'static str,
    pub context_reasoning: &'static str,
    pub context_auto_compacts: fn(u32) -> String,
    pub context_cache_expires: fn(i64) -> String,
    pub context_cache_expired: &'static str,
    pub context_after_compaction: &'static str,

    // A sent message's sender and its steer mark.
    /// Names the sender of a message another agent sent, when its thread
    /// has no title to show.
    pub agent_sender: &'static str,
    pub open_sender_thread: &'static str,
    pub show_full_message: &'static str,
    /// The mark over a message that steered a running turn, and its
    /// tooltip.
    pub steer_mark: &'static str,
    pub steer_unread: &'static str,
    pub steer_tooltip: &'static str,
    pub steer_promoted_tooltip: &'static str,
    pub steer_unread_tooltip: &'static str,
    /// Over a message the server sent on its own.
    pub sent_by_server: &'static str,

    // The notice over the composer while a usage limit holds the run.
    pub limit_reached: &'static str,
    /// On the error of a run that did not find the project's folder.
    pub change_folder: &'static str,
    pub limit_resumes: fn(&str) -> String,
    pub limit_reset: fn(&str) -> String,
    pub limit_resets: fn(&str) -> String,
    pub limit_reset_unknown: &'static str,
    pub limit_resume_at_reset: &'static str,
    pub limit_cancel_auto_resume: &'static str,
    pub limit_resume_now: &'static str,
    pub limit_snooze_until_reset: &'static str,
    pub limit_wake_now: &'static str,

    // What the provider waits on.
    /// The composer's placeholder while a question with options is shown.
    pub own_answer_placeholder: &'static str,
    /// The composer's placeholder while a question without options is shown.
    pub type_your_answer: &'static str,
    /// The composer's placeholder while a question takes only its options.
    pub choose_option_above: &'static str,
    pub previous_question: &'static str,
    pub next_question: &'static str,
    pub submit_answer: &'static str,
    pub submit_answers: &'static str,
    pub submitting: &'static str,
    pub provider_gone: &'static str,
    pub waiting_for_approval: &'static str,
    /// The heading and the line above the prompt, per kind of approval.
    pub command_approval: (&'static str, &'static str),
    pub file_change_approval: (&'static str, &'static str),
    pub file_read_approval: (&'static str, &'static str),
    pub permission_approval: (&'static str, &'static str),
    pub app_access_approval: (&'static str, &'static str),
    pub other_approval: (&'static str, &'static str),
    pub rail_previous_question: &'static str,
    /// A question that came without its text, by its number in the thread.
    pub earlier_question: fn(usize) -> String,
    pub setting_message_rail: &'static str,
    pub setting_message_rail_help: &'static str,
    pub setting_message_rail_keywords: &'static str,
    pub setting_chat_width: &'static str,
    pub setting_chat_width_help: &'static str,
    pub setting_chat_width_keywords: &'static str,
    pub chat_width_comfortable: &'static str,
    pub chat_width_wide: &'static str,
    pub chat_width_full: &'static str,
    pub setting_chat_diagrams: &'static str,
    pub setting_chat_diagrams_help: &'static str,
    pub setting_chat_diagrams_keywords: &'static str,
    pub setting_open_files: &'static str,
    pub setting_open_files_help: &'static str,
    pub setting_open_files_keywords: &'static str,
    pub open_files_in_tern: &'static str,
    pub open_files_with_their_app: &'static str,
    pub open_files_in_finder: &'static str,
    pub open_files_in_browser: &'static str,
    pub setting_open_html_files: &'static str,
    pub setting_open_html_files_help: &'static str,
    pub setting_open_html_files_keywords: &'static str,
    pub open_files_in_default_browser: &'static str,
    pub setting_auto_save: &'static str,
    pub setting_auto_save_help: &'static str,
    pub setting_auto_save_keywords: &'static str,
    pub minimap: &'static str,
    pub setting_minimap_help: &'static str,
    pub setting_minimap_keywords: &'static str,
}

impl Text {
    /// Why the thread on screen starts no side chat.
    pub fn side_chat_blocked(&self, blocked: Blocked) -> &'static str {
        match blocked {
            Blocked::SideChat => self.side_chat_in_side_chat,
            Blocked::Subagent => self.side_chat_in_subagent,
            Blocked::NotReady => self.side_chat_not_ready,
            Blocked::Unsupported => self.side_chat_unsupported,
            Blocked::NotStarted => self.side_chat_before_first_message,
        }
    }
}

/// How many files a sentence names. Of more it says how many.
const SHOWN_NAMES: usize = 3;

pub static EN: Text = Text {
    copy_as_markdown: "Copy as Markdown",
    copy_selection: "Copy Selection",
    rewind_ellipsis: "Rewind…",
    link_open_in_tern: "Open in tern",
    link_open_in_finder: by_platform(
        "Reveal in Finder",
        "Show in File Explorer",
        "Show in File Manager",
    ),
    link_open_in_browser: "Open in Browser",
    copy_link: "Copy Link",
    link_open_thread: "Open Thread",
    thread_link_not_found: "Couldn't find that thread. It may be archived or deleted, or on a server tern isn't connected to.",
    copy_relative_path: "Copy Relative Path",
    copy_command: "Copy Command",
    copy_output: "Copy Output",
    copy_path: "Copy Path",
    reveal_in_finder: by_platform(
        "Reveal in Finder",
        "Show in File Explorer",
        "Show in File Manager",
    ),

    file_line: |line| format!("line {line}"),
    file_line_cut_short: |line| format!("line {line}, cut short by the server"),
    cut_short: "cut short by the server",
    copy_path_with_line: "Copy Path with Line",
    open_with_default_app: "Open with Default App",
    select_all: "Select All",
    show_source: "Show source",
    show_preview: "Show preview",
    picture_cut_short: "The server cut this SVG short. Its code shows instead.",
    picture_too_large: "This SVG is too large to preview. Its code shows instead.",
    picture_broken: "This SVG can't be drawn. Its code shows instead.",
    drawing_diagram: "Drawing diagram…",
    show_diagram: "Show diagram",
    show_diagram_code: "Show code",
    diagram_not_drawn: "Couldn't draw this diagram",
    enlarge_diagram: "View larger",
    diagram: "Mermaid diagram",
    show_markdown_source: "Show markdown source",
    show_rendered_markdown: "Show rendered markdown",
    open_in_browser_tab: "Open in browser tab",
    enable_word_wrap: "Enable word wrap",
    disable_word_wrap: "Disable word wrap",
    copy_contents: "Copy contents",
    save_file: "Save file",
    could_not_save_changes: |name, reason| format!("Couldn't save changes to {name}. {reason}"),
    could_not_save_file: |name, reason| format!("Couldn't save {name}. {reason}"),
    menu_save_changes: "Save Changes",
    unsaved_one_title: |name| format!("Save changes to {name}?"),
    unsaved_many_title: |count| format!("Save changes to {count} files?"),
    unsaved_body: "If you don't save them, your changes are lost.",
    save: "Save",
    dont_save: "Don't Save",
    changed_on_disk: |name| format!("{name} changed on disk after you edited it."),
    not_saved_before_disconnect: |names| {
        let files = match names.split_at_checked(SHOWN_NAMES) {
            Some((shown, more @ [_, ..])) => {
                format!("{} and {} more", shown.join(", "), more.len())
            }
            _ => names.join(", "),
        };
        format!(
            "Not saved before the server disconnected: {files}\nYour edits stay until you quit tern.\nConnect to the server again and open the file to check that they are saved."
        )
    },
    overwrite_file: "Overwrite",
    reload_file: "Reload",
    reload_file_help: "Discard your edits and show the file on disk",
    refresh_file: "Refresh",
    refreshing_file: "Refreshing…",
    menu_refresh_file: "Refresh File",
    could_not_refresh_file: |name, reason| {
        format!("{name} couldn't be refreshed and shows its earlier contents. {reason}")
    },
    refresh_server_away: "The server isn't responding. Check the connection and try again.",
    open_in_editor: |editor| format!("Open in {editor}"),
    choose_editor: "Choose editor",
    file_explorer: "File Explorer",
    files_app: "File Manager",
    editor_not_found: |editor, command| {
        format!(
            "Couldn't find {editor} on the server. Check that the {command} command is installed."
        )
    },
    editor_unsupported: |editor| format!("This server can't open {editor}."),
    editor_bad_path: |editor| {
        format!("{editor} can't open a path with line breaks or double quotes.")
    },
    editor_target_missing: |name| format!("{name} isn't there anymore."),
    editor_failed: |editor, reason| format!("Couldn't open {editor}. {reason}"),
    save_refused_folder: "This server doesn't save files in this folder.",
    save_refused_link: "Its path leads outside the folder or into Git's own files.",
    save_refused_write: "The file can't be written. Check its permissions and free space.",

    could_not_open_file: |name| format!("Couldn't open {name}"),
    dismiss_notice: "Dismiss",
    outside_on_remote: "Files outside the thread's folder can't be opened from a remote server.",
    not_a_file: "It's a folder or a special file, not a regular file.",
    not_text: "This file isn't text.",
    unreadable: "The file is missing or can't be read.",

    start_thread_in: |project| format!("Send a message to start a thread in {project}."),
    start_thread_without_project: "Send a message to start a thread without a project.",
    no_project_folder: "The thread works in a new folder of its own.",
    start_subagent_of: |thread| format!("Send a message to start a subagent of {thread}."),
    subagent_without_attachments: "A subagent starts with text only. Attach files after it starts.",
    thread_not_loaded: "This thread could not be loaded.",
    no_messages_yet: "No messages yet.",
    loading_earlier: "Loading earlier messages…",
    earlier_retry: "Retry",
    earlier_failed: |reason| format!("Earlier messages did not load. {reason}"),

    side_chat: "Side chat",
    delete_side_chat: "Delete side chat",
    close_side_chat: "Close side chat",
    side_chat_deleted: "This side chat was deleted.",
    delete_side_chat_title: "Delete side chat?",
    delete_side_chat_body: |title| {
        format!("“{title}” and its conversation history will be deleted. This cannot be undone.")
    },
    side_chat_in_side_chat: "Side chats cannot start side chats.",
    side_chat_in_subagent: "Subagent threads cannot start side chats.",
    side_chat_before_first_message: "Side chats start after the first message.",
    side_chat_not_ready: "Side chats are not ready yet. Try again in a moment.",
    side_chat_unsupported: "This server can't start side chats yet.",
    side_chat_already_starting: "Another side chat is still starting.",
    side_chat_not_started: "Could not start a side chat.",
    side_chat_not_queued: "A queued message can't move to a side chat. Remove /side or /btw to save it.",
    working: "Working…",
    stopping: "Stopping…",
    attached: |names| format!("Attached {names}"),
    rewind_tooltip: "Go back to before this message",
    copy: "Copy",
    copy_tooltip: "Copy this answer as Markdown",
    fork: "Fork",
    fork_tooltip: "Start a new thread from this answer",
    plan: "Plan",
    find_in_thread: "Find in thread",
    menu_find_in_thread: "Find in Thread",
    find_previous: "Previous match",
    find_next: "Next match",
    find_close: "Close find",
    find_searching: "Searching…",
    loading_output: "Loading output…",
    mcp_app_note: "This tool has an interactive view that tern can't show yet. Its result is above.",
    working_for: |duration| format!("Working for {duration}"),
    steps_failed: |count| format!("{count} failed"),
    image_view_larger: "View Larger",
    image_copy: "Copy Image",
    image_save: "Save Image…",
    image_copy_address: "Copy Image Address",
    image_open_in_preview: mac_or("Open in Preview", "Open in Default Image Viewer"),
    image_open_failed: "Couldn’t open the image. Save a copy and open it in an image viewer.",
    browser_open_failed: "Couldn’t open the file in your browser. Check your default browser or open the file in tern.",
    image_close: "Close",
    image_previous: "Previous Image",
    image_next: "Next Image",
    image_unavailable: "Image unavailable. The file may have been moved or deleted.",
    mcp_sign_in: "Sign In",
    mcp_needs_sign_in: ("The ", " MCP server needs you to sign in"),
    mcp_signing_in: ("Signing in to the ", " MCP server…"),
    mcp_signed_in: ("Signed in to the ", " MCP server"),
    mcp_sign_in_failed: ("Couldn't sign in to the ", " MCP server"),
    mcp_sign_in_title: |server| format!("Sign in to {server}"),
    mcp_sign_in_help: "Approve access in your browser. It then opens a page that may not load: copy that page's address and paste it here.",
    mcp_sign_in_starting: "Starting the sign-in…",
    mcp_open_sign_in_page: "Open Sign-In Page",
    mcp_copy_sign_in_link: "Copy Link",
    mcp_callback_label: "Address of the page your browser opened",
    mcp_finish_sign_in: "Finish Sign-In",
    mcp_try_again: "Try Again",
    mcp_notice_mute: "Don't Show Again",
    mcp_notice_mute_title: |server| {
        format!(
            "Hide notices like this from {server} in every thread. Settings > MCP Servers shows them again."
        )
    },
    restart_retry: "Retry",
    restart_retrying: "Retrying…",
    restart_retry_title: "Continue the turn where it stopped",
    loading: "Loading…",
    rendering_preview: "Rendering preview…",
    stop_before_rewinding: "Stop the run before rewinding.",
    rewind_title: "Rewind to before this message?",
    rewind_body: "The messages from here on leave the conversation, and this one goes back into the composer.",
    rewind_conversation_and_files: "Rewind Conversation and Files",
    rewind_conversation: "Rewind Conversation",
    nothing_to_rewind: "There is nothing to rewind to here anymore.",
    show_changes_tooltip: "Show these changes",
    files_changed: |count| match count {
        1 => "1 file changed".to_owned(),
        count => format!("{count} files changed"),
    },
    more: "More",
    show_less: "Show less",
    cancel: "Cancel",
    delete: "Delete",

    context_label: |used, window, percent| {
        format!("Context {used} of {window} tokens, {percent}% used")
    },
    context_input: "Input",
    context_cached_input: "Cached input",
    context_output: "Output",
    context_reasoning: "Reasoning",
    context_auto_compacts: |percent| format!("Auto-compacts at {percent}%"),
    context_cache_expires: |minutes| format!("Cache expires in {}", duration_en(minutes)),
    context_cache_expired: "Cache expired",
    context_after_compaction: "Measured after the last compaction.",

    agent_sender: "Agent",
    open_sender_thread: "Open thread",
    show_full_message: "Show full message",
    steer_mark: "Steer",
    steer_unread: "Steer (waiting to be read)",
    steer_tooltip: "Steered the active turn",
    steer_promoted_tooltip: "Originally queued, then promoted to steer the active turn",
    steer_unread_tooltip: "Waiting for the agent to read this. It reads steers between steps, after a running command finishes.",
    sent_by_server: "Sent by the server",

    limit_reached: "Usage limit reached",
    change_folder: "Change Folder",
    limit_resumes: |time| format!("Resumes {time}"),
    limit_reset: |time| format!("Reset {time}"),
    limit_resets: |time| format!("Resets {time}"),
    limit_reset_unknown: "Reset time unavailable; retry manually",
    limit_resume_at_reset: "Resume at reset",
    limit_cancel_auto_resume: "Cancel auto-resume",
    limit_resume_now: "Resume now",
    limit_snooze_until_reset: "Snooze until reset",
    limit_wake_now: "Wake now",

    own_answer_placeholder: "Type your own answer, or leave this blank to use the selected option",
    type_your_answer: "Type your answer",
    choose_option_above: "Choose an option above",
    previous_question: "Previous",
    next_question: "Next question",
    submit_answer: "Submit answer",
    submit_answers: "Submit answers",
    submitting: "Submitting...",
    provider_gone: "Provider process is gone. Interrupt or restart the run to respond.",
    waiting_for_approval: "Waiting for approval",
    command_approval: ("Command approval", "Command"),
    file_change_approval: ("File change approval", "File change"),
    file_read_approval: ("File read approval", "File to read"),
    permission_approval: ("App permission approval", "Permission request"),
    app_access_approval: ("App access approval", "App access request"),
    other_approval: ("Approval", "Request"),
    rail_previous_question: "Previous question",
    earlier_question: |number| format!("Earlier question {number}"),
    setting_message_rail: "Show message rail",
    setting_message_rail_help: "Hover over the marks on the left to preview questions, and click to jump to them.",
    setting_message_rail_keywords: "navigation marks answer scroll minimap",
    setting_chat_width: "Chat width",
    setting_chat_width_help: "How wide messages and the composer can grow on large windows.",
    setting_chat_width_keywords: "column narrow wide full",
    chat_width_comfortable: "Comfortable",
    chat_width_wide: "Wide",
    chat_width_full: "Full",
    setting_chat_diagrams: "Show Mermaid diagrams",
    setting_chat_diagrams_help: "Show `mermaid` code blocks in messages as diagrams. Each block's button switches between the diagram and its code.",
    setting_chat_diagrams_keywords: "mermaid diagram chart flowchart sequence code block preview render",
    setting_open_files: "Open files",
    setting_open_files_help: "Where files named in the conversation open. HTML files follow ‘Open HTML files’ instead.",
    setting_open_files_keywords: by_platform(
        "viewer finder browser app",
        "viewer file explorer browser app",
        "viewer file manager browser app",
    ),
    open_files_in_tern: "In tern",
    open_files_with_their_app: "With Their App",
    open_files_in_finder: by_platform("In Finder", "In File Explorer", "In File Manager"),
    open_files_in_browser: "In Browser",
    setting_open_html_files: "Open HTML files",
    setting_open_html_files_help: "Where HTML files named in the conversation open. ‘In tern’ shows them in a browser tab in the panel. Shift-click a file's link to open just that file the other way.",
    setting_open_html_files_keywords: "html htm web page file browser default preview panel tab shift",
    open_files_in_default_browser: "In Default Browser",
    setting_auto_save: "Auto save",
    setting_auto_save_help: "Saves a file you edit in the panel once you stop typing. When off, ‘Save Changes’ saves it, and closing it asks first.",
    setting_auto_save_keywords: "autosave save file edit editor unsaved changes",
    minimap: "Minimap",
    setting_minimap_help: "Shows the whole file small beside its code. Click it or drag its frame to scroll.",
    setting_minimap_keywords: "mini map overview file code editor scroll panel",
};

pub static KO: Text = Text {
    copy_as_markdown: "Markdown으로 복사",
    copy_selection: "선택한 텍스트 복사",
    rewind_ellipsis: "되감기…",
    link_open_in_tern: "tern에서 열기",
    link_open_in_finder: by_platform(
        "Finder에서 보기",
        "파일 탐색기에서 보기",
        "파일 관리자에서 보기",
    ),
    link_open_in_browser: "브라우저에서 열기",
    copy_link: "링크 복사",
    link_open_thread: "스레드 열기",
    thread_link_not_found: "스레드를 찾지 못했어요. 보관했거나 삭제했을 수 있고, tern에 연결되지 않은 서버에 있을 수도 있어요.",
    copy_relative_path: "상대 경로 복사",
    copy_command: "명령 복사",
    copy_output: "출력 복사",
    copy_path: "경로 복사",
    reveal_in_finder: by_platform(
        "Finder에서 보기",
        "파일 탐색기에서 보기",
        "파일 관리자에서 보기",
    ),

    file_line: |line| format!("{line}행"),
    file_line_cut_short: |line| format!("{line}행, 서버에서 잘림"),
    cut_short: "서버에서 잘림",
    copy_path_with_line: "줄 번호와 함께 경로 복사",
    open_with_default_app: "기본 앱으로 열기",
    select_all: "모두 선택",
    show_source: "코드 보기",
    show_preview: "미리 보기",
    picture_cut_short: "서버에서 잘린 SVG라 코드로 보여요.",
    picture_too_large: "SVG가 너무 커서 코드로 보여요.",
    picture_broken: "그릴 수 없는 SVG라 코드로 보여요.",
    drawing_diagram: "다이어그램 그리는 중…",
    show_diagram: "다이어그램 보기",
    show_diagram_code: "코드 보기",
    diagram_not_drawn: "다이어그램을 그릴 수 없어요",
    enlarge_diagram: "크게 보기",
    diagram: "Mermaid 다이어그램",
    show_markdown_source: "마크다운 코드 보기",
    show_rendered_markdown: "마크다운 미리 보기",
    open_in_browser_tab: "브라우저 탭에서 열기",
    enable_word_wrap: "자동 줄바꿈 켜기",
    disable_word_wrap: "자동 줄바꿈 끄기",
    copy_contents: "내용 복사",
    save_file: "파일 저장",
    could_not_save_changes: |name, reason| {
        format!("{name}의 변경 사항을 저장하지 못했어요. {reason}")
    },
    could_not_save_file: |name, reason| format!("{name} 파일을 저장하지 못했어요. {reason}"),
    menu_save_changes: "변경 사항 저장",
    unsaved_one_title: |name| format!("{name}의 변경 사항을 저장할까요?"),
    unsaved_many_title: |count| format!("파일 {count}개의 변경 사항을 저장할까요?"),
    unsaved_body: "저장하지 않으면 변경 사항이 사라져요.",
    save: "저장",
    dont_save: "저장 안 함",
    changed_on_disk: |name| format!("편집한 뒤에 디스크의 {name} 파일이 바뀌었어요."),
    not_saved_before_disconnect: |names| {
        let files = match names.split_at_checked(SHOWN_NAMES) {
            Some((shown, more @ [_, ..])) => format!("{} 외 {}개", shown.join(", "), more.len()),
            _ => names.join(", "),
        };
        format!(
            "서버와 연결을 끊기 전에 저장하지 못했어요: {files}\n변경 사항은 tern을 종료할 때까지 남아 있어요.\n서버에 다시 연결한 뒤 파일을 열어 저장됐는지 확인해 주세요."
        )
    },
    overwrite_file: "덮어쓰기",
    reload_file: "다시 불러오기",
    reload_file_help: "내 편집을 버리고 디스크의 내용을 표시해요",
    refresh_file: "새로고침",
    refreshing_file: "새로고침 중…",
    menu_refresh_file: "파일 새로고침",
    could_not_refresh_file: |name, reason| {
        format!("{name} 파일을 새로고침하지 못해 이전 내용이 보여요. {reason}")
    },
    refresh_server_away: "서버가 응답하지 않아요. 연결을 확인하고 다시 시도하세요.",
    open_in_editor: |editor| format!("{editor}에서 열기"),
    choose_editor: "편집기 선택",
    file_explorer: "파일 탐색기",
    files_app: "파일 관리자",
    editor_not_found: |editor, command| {
        format!(
            "서버에서 {editor} 앱을 찾지 못했어요. {command} 명령이 설치되어 있는지 확인하세요."
        )
    },
    editor_unsupported: |editor| format!("이 서버는 {editor} 앱으로 열 수 없어요."),
    editor_bad_path: |editor| {
        format!("줄바꿈이나 큰따옴표가 들어간 경로는 {editor} 앱으로 열 수 없어요.")
    },
    editor_target_missing: |name| format!("{name} 파일이 더 이상 없어요."),
    editor_failed: |editor, reason| format!("{editor} 앱을 열지 못했어요. {reason}"),
    save_refused_folder: "이 서버는 이 폴더의 파일을 저장하지 않아요.",
    save_refused_link: "경로가 폴더 밖이나 Git 내부 파일을 가리켜요.",
    save_refused_write: "파일에 쓸 수 없어요. 권한과 남은 공간을 확인하세요.",

    could_not_open_file: |name| format!("{name} 파일을 열지 못했어요"),
    dismiss_notice: "닫기",
    outside_on_remote: "작업 폴더 밖 파일은 원격 서버에서 열 수 없어요.",
    not_a_file: "폴더나 특수 파일이라 열 수 없어요.",
    not_text: "텍스트 파일이 아니에요.",
    unreadable: "파일이 없거나 읽을 수 없어요.",

    start_thread_in: |project| format!("메시지를 보내면 {project}에서 새 스레드가 시작돼요."),
    start_thread_without_project: "메시지를 보내면 프로젝트 없이 새 스레드가 시작돼요.",
    no_project_folder: "스레드마다 새 폴더를 만들어 그 안에서 작업해요.",
    start_subagent_of: |thread| format!("메시지를 보내면 {thread}의 서브에이전트가 시작돼요."),
    subagent_without_attachments: "서브에이전트는 글로만 시작할 수 있어요. 파일은 시작한 뒤에 첨부해 주세요.",
    thread_not_loaded: "이 스레드를 불러오지 못했어요.",
    no_messages_yet: "아직 메시지가 없어요.",
    loading_earlier: "이전 메시지를 불러오는 중…",
    earlier_retry: "재시도",
    earlier_failed: |reason| format!("이전 메시지를 불러오지 못했어요. {reason}"),

    side_chat: "사이드 채팅",
    delete_side_chat: "사이드 채팅 삭제",
    close_side_chat: "사이드 채팅 닫기",
    side_chat_deleted: "삭제된 사이드 채팅이에요.",
    delete_side_chat_title: "사이드 채팅을 삭제할까요?",
    delete_side_chat_body: |title| {
        format!("“{title}” 사이드 채팅과 대화 기록이 삭제돼요. 되돌릴 수 없어요.")
    },
    side_chat_in_side_chat: "사이드 채팅에서는 사이드 채팅을 열 수 없어요.",
    side_chat_in_subagent: "서브에이전트 스레드에서는 사이드 채팅을 열 수 없어요.",
    side_chat_before_first_message: "첫 메시지를 보낸 뒤에 사이드 채팅을 열 수 있어요.",
    side_chat_not_ready: "사이드 채팅을 준비하는 중이에요. 잠시 후 다시 시도하세요.",
    side_chat_unsupported: "이 서버는 아직 사이드 채팅을 지원하지 않아요.",
    side_chat_already_starting: "다른 사이드 채팅을 여는 중이에요.",
    side_chat_not_started: "사이드 채팅을 시작하지 못했어요.",
    side_chat_not_queued: "대기 중인 메시지는 사이드 채팅으로 옮길 수 없어요. /side나 /btw를 지우면 저장돼요.",
    working: "작업 중…",
    stopping: "중지하는 중…",
    attached: |names| format!("첨부: {names}"),
    rewind_tooltip: "이 메시지 전으로 돌아가기",
    copy: "복사",
    copy_tooltip: "이 답변을 Markdown으로 복사",
    fork: "분기",
    fork_tooltip: "이 답변에서 새 스레드 시작",
    plan: "계획",
    find_in_thread: "스레드에서 찾기",
    menu_find_in_thread: "스레드에서 찾기",
    find_previous: "이전 결과",
    find_next: "다음 결과",
    find_close: "찾기 닫기",
    find_searching: "찾는 중…",
    loading_output: "출력 불러오는 중…",
    mcp_app_note: "이 도구의 대화형 화면은 아직 tern에서 볼 수 없어요. 위에 결과만 보여요.",
    working_for: |duration| format!("작업 중 {duration}"),
    steps_failed: |count| format!("{count}개 실패"),
    image_view_larger: "크게 보기",
    image_copy: "이미지 복사",
    image_save: "이미지 저장…",
    image_copy_address: "이미지 주소 복사",
    image_open_in_preview: mac_or("미리보기에서 열기", "기본 이미지 뷰어에서 열기"),
    image_open_failed: "이미지를 열지 못했어요. 사본을 저장한 뒤 이미지 뷰어에서 열어 보세요.",
    browser_open_failed: "브라우저에서 파일을 열지 못했어요. 기본 브라우저 설정을 확인하거나 tern에서 파일을 열어 보세요.",
    image_close: "닫기",
    image_previous: "이전 이미지",
    image_next: "다음 이미지",
    image_unavailable: "이미지를 볼 수 없어요. 파일이 옮겨졌거나 삭제됐을 수 있어요.",
    mcp_sign_in: "로그인",
    mcp_needs_sign_in: ("", " MCP 서버에 로그인해야 해요"),
    mcp_signing_in: ("", " MCP 서버에 로그인하는 중…"),
    mcp_signed_in: ("", " MCP 서버에 로그인했어요"),
    mcp_sign_in_failed: ("", " MCP 서버에 로그인하지 못했어요"),
    mcp_sign_in_title: |server| format!("{server}에 로그인"),
    mcp_sign_in_help: "브라우저에서 접근을 허용하세요. 그다음 열리는 페이지는 제대로 뜨지 않을 수 있어요. 그 페이지의 주소를 복사해 여기에 붙여 넣으세요.",
    mcp_sign_in_starting: "로그인을 시작하는 중…",
    mcp_open_sign_in_page: "로그인 페이지 열기",
    mcp_copy_sign_in_link: "링크 복사",
    mcp_callback_label: "브라우저가 연 페이지의 주소",
    mcp_finish_sign_in: "로그인 완료",
    mcp_try_again: "다시 시도",
    mcp_notice_mute: "다시 보지 않기",
    mcp_notice_mute_title: |server| {
        format!(
            "모든 스레드에서 {server}의 이런 알림을 숨겨요. 설정의 MCP 서버에서 다시 볼 수 있어요."
        )
    },
    restart_retry: "다시 시도",
    restart_retrying: "다시 시도하는 중…",
    restart_retry_title: "멈춘 곳부터 이어서 실행해요",
    loading: "불러오는 중…",
    rendering_preview: "미리보기 만드는 중…",
    stop_before_rewinding: "되감기 전에 실행을 중지하세요.",
    rewind_title: "이 메시지 전으로 되감을까요?",
    rewind_body: "이 메시지부터 뒤의 대화가 지워지고 이 메시지는 입력창으로 돌아가요.",
    rewind_conversation_and_files: "대화와 파일 되감기",
    rewind_conversation: "대화 되감기",
    nothing_to_rewind: "여기서는 더 이상 되감을 곳이 없어요.",
    show_changes_tooltip: "이 변경 사항 보기",
    files_changed: |count| format!("파일 {count}개 변경"),
    more: "더 보기",
    show_less: "간략히 보기",
    cancel: "취소",
    delete: "삭제",

    context_label: |used, window, percent| {
        format!("컨텍스트 {used}/{window} 토큰, {percent}% 사용")
    },
    context_input: "입력",
    context_cached_input: "캐시된 입력",
    context_output: "출력",
    context_reasoning: "추론",
    context_auto_compacts: |percent| format!("{percent}%에서 자동 압축"),
    context_cache_expires: |minutes| format!("캐시 {} 후 만료", duration_ko(minutes)),
    context_cache_expired: "캐시 만료됨",
    context_after_compaction: "마지막 압축 이후 기준이에요.",

    agent_sender: "에이전트",
    open_sender_thread: "스레드 열기",
    show_full_message: "전체 메시지 보기",
    steer_mark: "실행 중에 보냄",
    steer_unread: "실행 중에 보냄 (읽기 전)",
    steer_tooltip: "진행 중인 실행에 보냈어요",
    steer_promoted_tooltip: "대기 중이던 메시지를 진행 중인 실행에 보냈어요",
    steer_unread_tooltip: "에이전트가 아직 읽지 않았어요. 실행 중인 명령이 끝나면 단계 사이에 읽어요.",
    sent_by_server: "서버가 보냄",

    limit_reached: "한도 도달",
    change_folder: "폴더 변경",
    limit_resumes: |time| format!("{time}에 재개"),
    limit_reset: |time| format!("{time}에 초기화됨"),
    limit_resets: |time| format!("{time}에 초기화"),
    limit_reset_unknown: "초기화 시간을 알 수 없어요. 직접 다시 시도하세요.",
    limit_resume_at_reset: "초기화되면 재개",
    limit_cancel_auto_resume: "자동 재개 취소",
    limit_resume_now: "지금 재개",
    limit_snooze_until_reset: "초기화될 때까지 미루기",
    limit_wake_now: "미루기 해제",

    own_answer_placeholder: "직접 답을 입력하거나, 비워 두면 고른 답으로 보내요",
    type_your_answer: "답을 입력하세요",
    choose_option_above: "위에서 답을 고르세요",
    previous_question: "이전",
    next_question: "다음 질문",
    submit_answer: "답변 보내기",
    submit_answers: "답변 보내기",
    submitting: "보내는 중…",
    provider_gone: "에이전트 프로세스가 종료됐어요. 응답하려면 실행을 중단하거나 다시 시작하세요.",
    waiting_for_approval: "승인 대기 중",
    command_approval: ("명령 승인", "명령"),
    file_change_approval: ("파일 변경 승인", "파일 변경"),
    file_read_approval: ("파일 읽기 승인", "읽을 파일"),
    permission_approval: ("앱 권한 승인", "권한 요청"),
    app_access_approval: ("앱 접근 승인", "앱 접근 요청"),
    other_approval: ("승인", "요청"),
    rail_previous_question: "이전 질문",
    earlier_question: |number| format!("이전 질문 {number}"),
    setting_message_rail: "메시지 바로가기 보기",
    setting_message_rail_help: "왼쪽 여백에 표시된 눈금에 마우스를 올리면 질문과 답변이 보여요. 클릭하면 해당 질문으로 이동해요.",
    setting_message_rail_keywords: "레일 미리보기 스크롤 대화 이동 rail",
    setting_chat_width: "대화 너비",
    setting_chat_width_help: "창이 넓을 때 대화와 입력창을 어디까지 넓힐지 정해요.",
    setting_chat_width_keywords: "너비 넓게 좁게 width",
    chat_width_comfortable: "기본",
    chat_width_wide: "넓게",
    chat_width_full: "최대",
    setting_chat_diagrams: "Mermaid 다이어그램 표시",
    setting_chat_diagrams_help: "메시지의 `mermaid` 코드 블록을 다이어그램으로 표시해요. 블록마다 있는 버튼으로 다이어그램과 코드를 바꿔 볼 수 있어요.",
    setting_chat_diagrams_keywords: "머메이드 다이어그램 도표 순서도 시퀀스 코드 블록 미리 보기 mermaid diagram flowchart",
    setting_open_files: "파일 열기",
    setting_open_files_help: "대화 속 파일 링크를 누르면 열 곳을 정해요. HTML 파일은 ‘HTML 파일 열기’에서 따로 정해요.",
    setting_open_files_keywords: by_platform(
        "뷰어 Finder 브라우저 앱",
        "뷰어 파일 탐색기 브라우저 앱",
        "뷰어 파일 관리자 브라우저 앱",
    ),
    open_files_in_tern: "tern에서",
    open_files_with_their_app: "기본 앱으로",
    open_files_in_finder: by_platform("Finder에서", "파일 탐색기에서", "파일 관리자에서"),
    open_files_in_browser: "브라우저에서",
    setting_open_html_files: "HTML 파일 열기",
    setting_open_html_files_help: "대화 속 HTML 파일 링크를 누르면 열 곳을 정해요. ‘tern에서’를 고르면 패널의 브라우저 탭에 열려요. Shift 키를 누른 채 링크를 클릭하면 그 파일만 반대쪽에서 열려요.",
    setting_open_html_files_keywords: "HTML 웹 페이지 파일 브라우저 기본 브라우저 미리 보기 패널 탭 html htm web page file browser shift",
    open_files_in_default_browser: "기본 브라우저에서",
    setting_auto_save: "자동 저장",
    setting_auto_save_help: "패널에서 편집한 파일을 입력이 멈추면 저장해요. 끄면 ‘변경 사항 저장’으로 직접 저장하고 저장하지 않은 파일은 닫기 전에 물어봐요.",
    setting_auto_save_keywords: "자동저장 저장 파일 편집 편집기 변경 사항 autosave save",
    minimap: "미니맵",
    setting_minimap_help: "코드 옆에 파일 전체를 작게 표시해요. 클릭하거나 테두리를 끌면 코드가 스크롤돼요.",
    setting_minimap_keywords: "미니 맵 축소 전체 보기 파일 코드 편집기 스크롤 패널 minimap",
};

/// Minutes as "3m", or "1h 5m" from an hour on.
fn duration_en(minutes: i64) -> String {
    match (minutes / 60, minutes % 60) {
        (0, minutes) => format!("{minutes}m"),
        (hours, 0) => format!("{hours}h"),
        (hours, minutes) => format!("{hours}h {minutes}m"),
    }
}

/// Minutes as "3분", or "1시간 5분" from an hour on.
fn duration_ko(minutes: i64) -> String {
    match (minutes / 60, minutes % 60) {
        (0, minutes) => format!("{minutes}분"),
        (hours, 0) => format!("{hours}시간"),
        (hours, minutes) => format!("{hours}시간 {minutes}분"),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn files_that_were_not_saved_are_named_up_to_three() {
        let one = ["one.rs"];
        let four = ["a.rs", "b.rs", "c.rs", "d.rs"];
        for (locale, one_says, three_say, four_say) in [
            (
                Locale::English,
                "Not saved before the server disconnected: one.rs",
                "Not saved before the server disconnected: a.rs, b.rs, c.rs",
                "Not saved before the server disconnected: a.rs, b.rs, c.rs and 1 more",
            ),
            (
                Locale::Korean,
                "서버와 연결을 끊기 전에 저장하지 못했어요: one.rs",
                "서버와 연결을 끊기 전에 저장하지 못했어요: a.rs, b.rs, c.rs",
                "서버와 연결을 끊기 전에 저장하지 못했어요: a.rs, b.rs, c.rs 외 1개",
            ),
        ] {
            let says = text(locale).not_saved_before_disconnect;
            let cases = [
                (&one[..], one_says),
                (&four[..3], three_say),
                (&four, four_say),
            ];
            for (names, expected) in cases {
                assert_eq!(says(names).lines().next(), Some(expected));
            }
        }
    }

    #[test]
    fn desktop_labels_follow_the_platform_in_both_languages() {
        let en = text(Locale::English);
        let ko = text(Locale::Korean);
        if cfg!(target_os = "macos") {
            assert_eq!(en.image_open_in_preview, "Open in Preview");
            assert_eq!(ko.image_open_in_preview, "미리보기에서 열기");
            assert_eq!(en.link_open_in_finder, "Reveal in Finder");
            assert_eq!(ko.link_open_in_finder, "Finder에서 보기");
        } else {
            assert_eq!(en.image_open_in_preview, "Open in Default Image Viewer");
            assert_eq!(ko.image_open_in_preview, "기본 이미지 뷰어에서 열기");
            assert_eq!(
                en.link_open_in_finder,
                if cfg!(windows) {
                    "Show in File Explorer"
                } else {
                    "Show in File Manager"
                }
            );
            assert_eq!(
                ko.link_open_in_finder,
                if cfg!(windows) {
                    "파일 탐색기에서 보기"
                } else {
                    "파일 관리자에서 보기"
                }
            );
        }
    }
}
