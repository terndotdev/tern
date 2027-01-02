//! The composer of a conversation: what the user types and attaches, the menu over its text,
//! and what its buttons and keys do. What it goes by of the conversation is given to it
//! ([`Composer::show`]), and it asks for what it cannot do itself by [`Ask`]. It is drawn by
//! the view that it is in ([`Composer::render`]), which has the other features' parts of it.

use std::cell::Cell;
use std::rc::Rc;
use std::sync::Arc;

use gpui_kit::component::input::{InputEvent, TextareaState};
use gpui_kit::*;
use tern_composer::attachments::AttachError;
use tern_composer::composer_attachments::{ComposerAttachments, Staged};
use tern_composer::dispatch::{self, DispatchMode, FollowUp};
use tern_composer::drafts::{self, Draft};
use tern_composer::returned::Insertion;
use tern_composer::shown::{Intake, QuestionKey, Shown, Step};
use tern_protocol::attachments::Attachment;
use tern_protocol::ids::RunId;
use tern_protocol::project::SearchEntriesResult;
use tern_protocol::thread::PromptSuggestion;
use tern_ui::Sends;

use crate::catalog::CommandCatalog;
use crate::composition::Marked;
use crate::held::Held;
use crate::intake::Preview;
use crate::menu::Menu;
use crate::text::t;
use crate::{chips, field};

/// A composer, which the view that it is in draws again as it changes.
pub struct Composer {
    /// Its text and its files.
    pub(crate) held: Held,
    /// The `@`, `/` and `$` menu over the text.
    pub(crate) menu: Menu,
    /// What it goes by of the conversation.
    pub(crate) shown: Shown,
    /// Why the last file was turned away, until the next comes in.
    pub(crate) attach_error: Option<SharedString>,
    pub(crate) uses: Uses,
    /// Who hears what it asks, as of where it is.
    asks: Option<Sends<Ask>>,
    /// Whether that is a thread or a new one, to send to.
    is_somewhere: bool,
    /// The prompts that the user sent, the oldest first.
    sent: SentPrompts,
    /// Whether the pointer was last drawn as a hand, over a web link with the primary modifier
    /// held, so a move on or off one draws it again.
    pub(crate) link_hover: Rc<Cell<bool>>,
    /// Where it and what shows above it were last drawn, in window coordinates, for the
    /// floating player to keep clear of.
    pub(crate) bounds: Rc<Cell<Bounds<Pixels>>>,
    _events: [Subscription; 2],
}

type SentPrompts = Rc<dyn Fn(&App) -> Vec<SharedString>>;

/// What a composer uses of the app that it is in.
#[derive(Clone, Copy)]
pub struct Uses {
    pub settings: fn(&App) -> Settings,
    /// Opens the model menu, as `/model` does.
    pub open_models: fn(&mut Window, &mut App),
}

/// What the user chose for it in the settings.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Settings {
    /// What a message sent during a run does.
    pub follow_up: FollowUp,
    /// Whether a newline at the end of a Markdown list item goes on with the list.
    pub continues_lists: bool,
    /// Whether skills join the commands of `/`.
    pub skills_in_commands: bool,
    /// The keys that send the other way, as they are shown.
    pub alternate_keys: Option<String>,
    /// Whether those are the platform's secondary Enter (Cmd+Enter on macOS, Ctrl+Enter
    /// elsewhere), which the text field takes for an Enter too.
    pub alternate_is_enter: bool,
}

/// What a composer asks of the conversation that it is in.
pub enum Ask {
    /// The user sends what it holds, the other way from the setting during a run when
    /// `alternate`. It is read as this is heard, so that what went is not sent again. It goes
    /// as the answer to `question` where one showed, or saves the message of the run `editing`.
    Send {
        question: Option<QuestionKey>,
        editing: Option<RunId>,
        alternate: bool,
    },
    Stop,
    /// To go on with the queue that a stop held.
    Resume,
    /// To put away what is suggested after this run.
    Dismiss(RunId),
    /// The user attaches files, so what failed before is over.
    Attach,
    /// To have the user pick files for it ([`intake::ask_for_files`](crate::intake::ask_for_files)).
    Pick,
    /// They typed this so far for the question that shows.
    Type {
        question: QuestionKey,
        text: String,
    },
    /// They go on from the question that shows, whose answer this is.
    Leave {
        question: QuestionKey,
        step: Step,
        /// The text, where an input method still composes in it, which it does not tell of.
        composed: Option<String>,
        files: Vec<Staged<Preview>>,
    },
    /// The answer that was refused: its files and, if `text` says so, its text.
    BringBack {
        text: bool,
    },
    /// The files of `folder` that match `query`, for the `@` menu ([`Composer::take_files`]).
    Search {
        folder: String,
        query: String,
    },
    /// A file that it does not hold any more was read, or why not.
    FileRead {
        file: String,
        result: Result<Arc<Attachment>, AttachError>,
        preview: Option<Preview>,
    },
    /// It can take what came back to it.
    TakeDraft,
    /// To open a link that the user clicked in the text, a web page the other way from their
    /// choice where `other_way`.
    OpenLink {
        href: String,
        other_way: bool,
    },
}

impl Composer {
    pub fn new(uses: Uses, window: &mut Window, cx: &mut Context<Self>) -> Self {
        let field = field::new(window, cx);
        let typed = cx.subscribe_in(&field, window, |this, _, event, window, cx| match event {
            // The input component also submits on the platform's secondary Enter. Once the
            // alternate send moves off that chord, it is none of a composer's keys. Other
            // commands get the key first.
            InputEvent::PressEnter {
                shift: false,
                secondary,
            } => {
                if !secondary || (this.uses.settings)(cx).alternate_is_enter {
                    this.send(false, cx);
                }
            }
            InputEvent::Change => {
                this.text_changed(cx);
                // Some input methods end what they composed with this alone.
                this.ask_for_draft(window, cx);
            }
            _ => {}
        });
        // An input method that takes back what it composed changes no text, and only this
        // tells of it.
        let composing = cx.observe_in(&field, window, |this, _, window, cx| {
            this.ask_for_draft(window, cx);
        });
        Self {
            menu: Menu::default(),
            held: Held::new(field),
            shown: Shown::nothing(),
            attach_error: None,
            uses,
            asks: None,
            is_somewhere: false,
            sent: Rc::new(|_| Vec::new()),
            link_hover: Rc::default(),
            bounds: Rc::default(),
            _events: [typed, composing],
        }
    }

    /// Has the arrows browse the prompts that `sent` gives, the oldest first.
    pub fn browse_sent(&mut self, sent: impl Fn(&App) -> Vec<SharedString> + 'static) {
        self.sent = Rc::new(sent);
    }

    /// Goes on by `shown` from now on.
    pub fn show(&mut self, shown: Shown, cx: &mut Context<Self>) {
        if self.shown != shown {
            if self.shown.folder != shown.folder {
                self.menu.forget_files();
            }
            self.shown = shown;
            cx.notify();
        }
    }

    /// Has `asks` hear what it asks from now on, where it is. That is `somewhere` if there is
    /// a thread or a new one to send to. What it holds of elsewhere is to go before
    /// ([`Self::leave`]).
    pub fn turn(&mut self, somewhere: bool, asks: Sends<Ask>, cx: &mut Context<Self>) {
        self.is_somewhere = somewhere;
        self.asks = Some(asks);
        cx.notify();
    }

    /// Gives what it holds, for what it is to hold elsewhere ([`Self::hold`]).
    pub fn leave(&mut self, cx: &mut Context<Self>) -> Draft<Staged<Preview>> {
        self.attach_error = None;
        self.menu.reset();
        self.held.leave(cx)
    }

    pub fn hold(&mut self, draft: Draft<Staged<Preview>>, cx: &mut Context<Self>) {
        self.held.hold(draft);
        cx.notify();
    }

    pub(crate) fn ask(&self, ask: Ask, cx: &mut Context<Self>) {
        if let Some(asks) = &self.asks {
            asks.send(ask, cx);
        }
    }

    /// Whether there is a thread or a new one to send to.
    pub(crate) fn is_somewhere(&self) -> bool {
        self.is_somewhere
    }

    /// Whether it takes files now.
    pub fn intake(&self) -> Intake {
        match self.is_somewhere {
            true => self.shown.intake(),
            false => Intake::Nowhere,
        }
    }

    /// The text field.
    pub fn field(&self) -> &Entity<TextareaState> {
        &self.held.field
    }

    /// What is attached.
    pub fn attachments(&self) -> &ComposerAttachments<Preview> {
        &self.held.attachments
    }

    /// The same, to begin and end files as reading them does.
    #[cfg(any(test, feature = "testing"))]
    pub fn attachments_mut(&mut self) -> &mut ComposerAttachments<Preview> {
        &mut self.held.attachments
    }

    /// Why the last file was turned away.
    #[cfg(any(test, feature = "testing"))]
    pub fn attach_error(&self) -> Option<&str> {
        self.attach_error.as_deref()
    }

    /// Where it and what shows above it are, read as they are laid out.
    pub fn bounds(&self) -> Rc<Cell<Bounds<Pixels>>> {
        self.bounds.clone()
    }

    /// Puts the caret in the text.
    pub fn focus(&self, window: &mut Window, cx: &mut App) {
        self.held.field.focus_handle(cx).focus(window, cx);
    }

    pub fn is_focused(&self, window: &Window, cx: &App) -> bool {
        self.held.field.focus_handle(cx).is_focused(window)
    }

    /// The text that it holds, also where a render is still to show it.
    pub fn text(&self, cx: &App) -> String {
        self.held.text(cx)
    }

    /// A copy of what it holds.
    pub fn draft(&self, cx: &App) -> Draft<Staged<Preview>> {
        self.held.draft(cx)
    }

    /// Puts the text that waits for a window in the field, where one is at hand.
    pub fn settle(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.held.show_waiting(window, cx);
    }

    /// Whether nothing is typed or attached.
    pub(crate) fn is_empty(&self, cx: &App) -> bool {
        self.held.field.read(cx).value().is_empty() && self.held.attachments.is_empty()
    }

    fn text_changed(&mut self, cx: &mut Context<Self>) {
        // An input method can end what it composed in the text of the place before, as the
        // field gets that of this one only with the next render. What is attached and answered
        // here goes by the text that waits.
        if self.held.text_waits() {
            return;
        }
        self.held.history.text_changed();
        // An attachment follows its chip, and the send button whether there is anything to
        // send.
        let text = self.held.field.read(cx).value();
        self.held.attachments.reconcile(&text);
        // While a question waits, what is typed is its answer.
        if let Some(question) = &self.shown.question {
            let question = question.key.clone();
            let text = text.to_string();
            self.ask(Ask::Type { question, text }, cx);
        }
        cx.notify();
    }

    /// Sends what it holds, the other way from the setting during a run when `alternate`. What
    /// that comes to the state decides.
    pub(crate) fn send(&mut self, alternate: bool, cx: &mut Context<Self>) {
        let question = self.shown.question.as_ref();
        let send = Ask::Send {
            question: question.map(|question| question.key.clone()),
            editing: self.shown.editing.clone(),
            alternate,
        };
        self.ask(send, cx);
    }

    /// Sends it as a click on the send button with `modifiers` held does.
    pub fn send_clicked(&mut self, modifiers: Modifiers, cx: &mut Context<Self>) {
        self.send(is_alternate(modifiers), cx);
    }

    /// How a message sent now meets the run under way.
    pub fn dispatch_mode(&self, alternate: bool, cx: &App) -> DispatchMode {
        let follow_up = (self.uses.settings)(cx).follow_up;
        dispatch::resolve(self.shown.under_way, alternate, follow_up)
    }

    /// The keys that send the other way: during a run they do. Otherwise they do what they do
    /// in the text.
    pub fn send_alternate(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let marked = self.marked(window, cx);
        if self.shown.under_way.is_none() || marked == Some(Marked::Candidate) {
            cx.propagate();
            return;
        }
        if marked.is_some() {
            self.keep_marked(window, cx);
        }
        // The field tells of the text it keeps once this returns. Sending waits for that, as a
        // plain Enter does, so the attachments and a waiting question's answer match what is
        // sent.
        cx.defer_in(window, |this, _, cx| this.send(true, cx));
    }

    pub fn stop(&mut self, cx: &mut Context<Self>) {
        self.ask(Ask::Stop, cx);
    }

    /// Goes back to the question before the one shown.
    pub fn previous_question(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.leave_question(Step::Previous, window, cx);
    }

    /// Moves on from the question shown: to the next one, or, after the last, sends the
    /// answers.
    pub fn advance_question(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.leave_question(Step::Next, window, cx);
    }

    /// Hands the answer to the question shown over, to hold that of the one at `step` from it.
    fn leave_question(&mut self, step: Step, window: &mut Window, cx: &mut Context<Self>) {
        let Some(question) = &self.shown.question else {
            return;
        };
        let question = question.key.clone();
        let leave = Ask::Leave {
            question,
            step,
            composed: self.text_composed(window, cx),
            files: self.held.attachments.items().to_vec(),
        };
        self.ask(leave, cx);
    }

    /// Asks for the answer that was refused, for as much of it as there is room for.
    pub fn answer_refused(&mut self, cx: &mut Context<Self>) {
        if self.held.attachments.is_empty() {
            let text = self.held.text(cx).is_empty();
            self.ask(Ask::BringBack { text }, cx);
        }
    }

    /// Saves the edit of the queued message that it holds. The button can still be there for a
    /// moment as the edit is over. What it holds then was not to go.
    pub fn save_edit(&mut self, cx: &mut Context<Self>) {
        if self.shown.editing.is_some() {
            self.send(false, cx);
        }
    }

    /// Gives what it holds, as a queued message is about to take its place.
    pub fn begin_edit(
        &mut self,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Draft<Staged<Preview>> {
        self.focus(window, cx);
        self.held.end_browsing();
        self.held.draft(cx)
    }

    /// Puts the caret after the text, as an edit begins.
    pub fn go_to_end(&self, cx: &mut Context<Self>) {
        self.held.field.update(cx, |field, cx| {
            let end = field.value().len();
            field.set_selected_range(end..end, cx);
        });
    }

    /// The suggestion to offer now: only while it is empty.
    pub(crate) fn suggestion(&self, cx: &App) -> Option<&PromptSuggestion> {
        let suggestion = self.shown.suggestion.as_ref();
        suggestion.filter(|_| self.is_empty(cx))
    }

    pub(crate) fn dismiss_suggestion(&mut self, cx: &mut Context<Self>) {
        if let Some(run) = self.suggestion(cx).map(|offered| offered.run_id.clone()) {
            self.ask(Ask::Dismiss(run), cx);
        }
    }

    /// Takes Up, or Down when `down`, to browse the prompts that the user sent. An edit of a
    /// queued message and a question hold the text.
    pub(crate) fn recall(&mut self, down: bool, window: &mut Window, cx: &mut Context<Self>) {
        let is_held = self.shown.editing.is_some() || self.shown.question.is_some();
        if self.held.text_waits() || is_held {
            return;
        }
        let sent = self.sent.clone();
        let Held {
            field,
            attachments,
            history,
            ..
        } = &mut self.held;
        if history.browse(down, field, attachments, |cx| sent(cx), window, cx) {
            cx.notify();
        }
    }

    /// Puts `prompt` in the composer of a new thread, under the draft that it held
    /// (`tern_composer::drafts::with_prompt`), and focuses it.
    pub fn fill(&mut self, prompt: &str, window: &mut Window, cx: &mut Context<Self>) {
        self.held.end_browsing();
        let held = self.held.text(cx);
        self.held.put_text(drafts::with_prompt(&held, prompt));
        self.focus(window, cx);
        cx.notify();
    }

    /// Puts the message `text`, which the thread was rewound to before, after what is typed.
    pub fn put_back(&mut self, text: &str, cx: &mut Context<Self>) {
        self.held.end_browsing();
        let typed = self.held.text(cx);
        self.held.put_text(match typed.trim().is_empty() {
            true => text.to_owned(),
            false => format!("{typed}\n\n{text}"),
        });
        cx.notify();
    }

    /// Puts a mention of the file at `path`, from the thread's folder, after the text, and the
    /// caret after it.
    pub fn mention_file(&mut self, path: &str, window: &mut Window, cx: &mut Context<Self>) {
        chips::mention_file(&self.held.field, path, window, cx);
        self.focus(window, cx);
    }

    /// Something came back to it, which it asks for once it can take it.
    pub fn draft_came(&mut self, cx: &mut Context<Self>) {
        self.held.draft_waits = true;
        self.ask(Ask::TakeDraft, cx);
    }

    /// Asks for what came back once nothing is composed.
    fn ask_for_draft(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.held.draft_waits && self.text_composed(window, cx).is_none() {
            self.ask(Ask::TakeDraft, cx);
        }
    }

    /// The text and the ids of the files that it holds, where it is to take what came back now.
    /// While an input method composes in the text, which goes by what was there as it began,
    /// that waits.
    pub fn takes_draft(
        &mut self,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Option<(String, Vec<String>)> {
        if !self.held.draft_waits || self.text_composed(window, cx).is_some() {
            return None;
        }
        self.held.draft_waits = false;
        self.held.end_browsing();
        self.held.show_waiting(window, cx);
        let files = self.held.attachments.items().iter();
        let files = files.map(|file| file.id.clone()).collect();
        Some((self.held.text(cx), files))
    }

    /// Holds this too. What it holds stays.
    pub fn take_back(
        &mut self,
        back: Vec<Insertion<Preview>>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        for insertion in back {
            // They all stay, for the user to take some out.
            if let Err(over) = self.held.take_back(insertion, window, cx) {
                self.attach_error = Some((t(cx).attach_error)(&over).into());
            }
        }
        cx.notify();
    }

    /// Holds what the state says, at once: what is typed next goes after it.
    pub fn compose(
        &mut self,
        text: Option<String>,
        files: Option<Vec<Staged<Preview>>>,
        cx: &mut Context<Self>,
    ) {
        if let Some(files) = files {
            self.held.attachments = ComposerAttachments::from_items(files);
            self.attach_error = None;
        }
        if let Some(text) = text {
            self.held.history.clear();
            self.held.put_text(text);
        }
        cx.notify();
    }

    /// Has the `/` and `$` menu offer `catalog` from now on.
    pub fn offer_commands(&mut self, catalog: CommandCatalog, cx: &mut Context<Self>) {
        self.menu.offer(catalog);
        cx.notify();
    }

    /// Takes the server's answer to a search of files in `folder`, if the `@` menu waits for it.
    pub fn take_files(
        &mut self,
        folder: &str,
        query: String,
        result: Result<SearchEntriesResult, String>,
        cx: &mut Context<Self>,
    ) {
        let here = self.shown.folder.as_deref() == Some(folder);
        if here && self.menu.take_files(query, result) {
            cx.notify();
        }
    }
}

/// Whether a click with `modifiers` held sends the other way from the setting.
pub(crate) fn is_alternate(modifiers: Modifiers) -> bool {
    match tern_ui::shortcut::PRIMARY_IS_CONTROL {
        true => modifiers.control,
        false => modifiers.platform,
    }
}
