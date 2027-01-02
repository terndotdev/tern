//! Keeps the state for a page, as the desktop's workspace does for its window.

use std::collections::HashMap;
use std::ops::Range;
use std::time::Duration;

use jiff::Timestamp;
use serde::Serialize;
use serde::de::DeserializeOwned;
use serde_json::Value;
use tern_connections::form::Step;
use tern_connections::pairing_link::typed_code;
use tern_connections::servers::ServerKey;
use tern_core::Instant;
use tern_core::command::Refused;
use tern_core::panel::{PanelMode, ToolLayout};
use tern_core::server_events::{ConnectionStatus, Event};
use tern_l10n::Locale;
use tern_notifications::badge::Badge;
use tern_notifications::mutes::Mutes;
use tern_protocol::command::{Command, DISPATCH_COMMAND, DispatchResult};
use tern_protocol::ids::{ThreadId, TurnItemId};
use tern_protocol::performance::{self, Mode};
use tern_protocol::search::{SEARCH_THREADS, SearchThreadsInput, SearchThreadsResult};
use tern_protocol::server::ConfigStreamEvent;
use tern_protocol::shell::ShellStreamItem;
use tern_protocol::thread::{
    GET_TURN_ITEM, GetTurnItemInput, GetTurnItemResult, SUBSCRIBE_COMMAND_OUTPUT, SUBSCRIBE_THREAD,
    SubscribeCommandOutputInput, SubscribeThreadInput,
};
use tern_protocol::usage_limits::{REFRESH_PROVIDERS, RefreshProvidersInput};
use tern_protocol::vcs::{StatusInput, VCS_REFRESH_STATUS};
use tern_providers::model_options::RememberedOptions;
use tern_sidebar::awaited::Origin;
use tern_sidebar::menus::Change;
use tern_sidebar::rows::List;
use tern_state::{
    Click, Compose, Effect, GitRequest, Input, Launch, LimitsRequest, Out, Pane, PanelPrefs,
    Request, Said, ServerId, ServerStatus, SidebarChange, SidebarPrefs, State, Watch, WatchId,
    route,
};

use crate::talk::{Lacks, OffsetAt, Talk};
use crate::wire::{
    Ask, Blocked, Call, Card, Composer, Failure, Form, Link, Opening, Page, Place, Row, Shelf,
    Turn, Words,
};
use crate::{left, list};

mod reply;

use reply::{Going, Lost, Typed};

/// What time it is, which every input comes with.
#[derive(Debug, Clone, Copy)]
pub struct Clock {
    /// By a clock that only goes on, since the page's own beginning.
    pub now: Duration,
    /// By the computer's clock.
    pub time: Timestamp,
}

pub struct Desk {
    state: State,
    /// The beginning of the page's clock.
    began: Instant,
    /// The server whose page this is, and this following of it.
    origin: ServerKey,
    server: ServerId,
    /// What the page has of each part.
    form: Form,
    link: Option<Link>,
    place: Place,
    /// What the state listed last, and the rows of it that the page has. There is no list
    /// while the rows have to be worked out again, whatever the next one is.
    list: Option<List<ServerKey>>,
    rows: Vec<Row>,
    none_match: bool,
    /// Which of these the page shows, and the cards it has for them by their threads.
    sight: Range<usize>,
    cards: HashMap<String, Card>,
    /// What the server was asked and did not answer yet, by the number of the call.
    asked: HashMap<u32, Asked>,
    calls: u32,
    /// The conversation of the thread on screen.
    talk: Talk,
    /// What the page follows of the server, by the number of the call, while it is connected.
    streams: HashMap<u32, Stream>,
    connected: bool,
    /// Whether the session may do more than read.
    operates: bool,
    /// Whether the user works in the page.
    active: bool,
    typed: Typed,
    /// Whether the text field is to hold what `typed` has.
    puts: bool,
    composer: Composer,
    /// The commands that went, by the number of the call, until the server says how that ended.
    sent: HashMap<u32, Command>,
    lost: Vec<Lost>,
}

/// What a stream is of.
#[derive(Debug, Clone, PartialEq)]
enum Stream {
    Conversation(ThreadId),
    Output(ThreadId, TurnItemId),
    Pressure(WatchId),
}

/// What is told if the server does not do it, or what it was asked for.
enum Asked {
    Command(Box<Refused>),
    Message(Going),
    Messages(String),
    Page(ThreadId, String),
    Item(ThreadId),
    Limits,
    Status {
        request: u64,
        folder: String,
        branch_alone: bool,
    },
}

/// What the page puts itself, in the language it shows.
pub fn words(korean: bool) -> Words {
    list::words(locale(korean))
}

fn locale(korean: bool) -> Locale {
    if korean {
        Locale::Korean
    } else {
        Locale::English
    }
}

/// How the state of a page begins.
fn launch(locale: Locale, active: bool, sidebar: SidebarPrefs) -> Launch {
    Launch {
        locale,
        active,
        drawer_was_open: false,
        thread_panel_open: false,
        panel: PanelPrefs {
            hidden: ToolLayout::default(),
            mode: PanelMode::Collapsed,
        },
        auto_save: true,
        model_options: RememberedOptions::default(),
        computer: None,
        muted: Mutes::default(),
        unseen: Badge::default(),
        sidebar,
        // A page shows no devices.
        auto_float: false,
    }
}

impl Desk {
    /// One that follows no server until the browser has a session.
    pub fn new(opening: Opening, offset: OffsetAt, clock: Clock) -> Self {
        let began = Instant::now();
        let sidebar = SidebarPrefs {
            collapsed: opening.folded.into_iter().collect(),
            ..SidebarPrefs::default()
        };
        let launch = launch(locale(opening.korean), true, sidebar);
        Self {
            state: State::new(launch, began + clock.now),
            began,
            origin: ServerKey(opening.origin),
            server: ServerId::fresh(),
            form: Form {
                pairing: false,
                problem: None,
            },
            link: None,
            place: Place {
                thread: None,
                open: None,
            },
            list: None,
            rows: Vec::new(),
            none_match: false,
            sight: 0..0,
            cards: HashMap::new(),
            asked: HashMap::new(),
            calls: 0,
            talk: Talk::nothing(locale(opening.korean), offset),
            streams: HashMap::new(),
            connected: false,
            operates: false,
            active: true,
            typed: Typed::nothing(),
            puts: false,
            composer: Composer {
                blocked: Some(Blocked::ReadOnly),
                declines: None,
                send: String::new(),
                failed: None,
            },
            sent: HashMap::new(),
            lost: Vec::new(),
        }
    }

    /// Takes in what the user or the connection did.
    pub fn apply(&mut self, ask: Ask, clock: Clock) -> Turn {
        let time = clock.time;
        let input = match ask {
            Ask::Pair { typed } => return self.pair(&typed, clock),
            Ask::NotPaired { problem } => {
                let steps = [Step::Pairing(false), Step::Say(problem)];
                return self.take(steps.map(Input::ConnectForm), clock);
            }
            Ask::SignedIn { operates } => {
                self.operates = operates;
                return self.sign_in(clock);
            }
            Ask::SignedOut => return self.sign_out(clock),
            Ask::Connecting => return self.linked(ConnectionStatus::Connecting, clock),
            Ask::Connected => return self.linked(ConnectionStatus::Connected, clock),
            Ask::Disconnected { reason } => {
                return self.linked(ConnectionStatus::Disconnected(reason), clock);
            }
            Ask::Active { active } => {
                self.active = active;
                Input::Activated(active)
            }
            Ask::Open { thread } => Input::Sidebar(SidebarChange::Clicked {
                thread: ThreadId(thread),
                click: Click::Open,
                time,
            }),
            Ask::Go { thread } => Input::Select(thread.map(ThreadId)),
            Ask::Pin { thread } => return self.change(Change::Pin, thread, clock),
            Ask::Unpin { thread } => return self.change(Change::Unpin, thread, clock),
            Ask::Unsettle { thread } => return self.change(Change::Unsettle, thread, clock),
            Ask::Settle { thread } => Input::Settle {
                threads: vec![ThreadId(thread)],
                origin: Origin::Sidebar,
            },
            Ask::Fold { group } => {
                let mut prefs = self.state.sidebar_prefs().clone();
                if !prefs.collapsed.remove(&group) {
                    prefs.collapsed.insert(group);
                }
                let folded = prefs.collapsed.iter().cloned().collect();
                let mut turn = self.take([Input::Sidebar(SidebarChange::Prefs(prefs))], clock);
                turn.folded = Some(folded);
                return turn;
            }
            Ask::Unfold { shelf } => Input::Sidebar(SidebarChange::ToggleShelf(match shelf {
                Shelf::Snoozed => tern_sidebar::Shelf::Snoozed,
                Shelf::Settled => tern_sidebar::Shelf::Settled,
            })),
            Ask::Search { query, composing } => Input::Sidebar(if composing {
                SidebarChange::Composing(query)
            } else {
                SidebarChange::Search(query)
            }),
            Ask::Sight { start, end } => {
                self.sight = start..end;
                return self.turn(Turn::empty(), clock);
            }
            Ask::FoldTurn { turn } => {
                self.talk.fold_turn(&turn);
                return self.take([], clock);
            }
            Ask::FoldSteps { group } => {
                self.talk.fold_steps(&group);
                return self.take([], clock);
            }
            Ask::FoldStep { step } => {
                let mut turn = Turn::empty();
                match self.talk.fold_step(&step) {
                    Some(Lacks::Item(thread_id, item_id)) => {
                        let input = GetTurnItemInput {
                            thread_id: thread_id.clone(),
                            item_id,
                        };
                        self.call(Asked::Item(thread_id), GET_TURN_ITEM, input, &mut turn);
                    }
                    Some(Lacks::Output(thread, item)) => {
                        self.stream(Stream::Output(thread, item), &mut turn);
                    }
                    None => {}
                }
                return self.turn(turn, clock);
            }
            Ask::Older => {
                let mut turn = Turn::empty();
                if let Some((thread, cursor)) = self.talk.older() {
                    let number = self.ask(Asked::Page(thread.clone(), cursor.clone()));
                    turn.pages.push(Page {
                        number,
                        thread: thread.0,
                        cursor,
                    });
                }
                return self.turn(turn, clock);
            }
            Ask::Reread => {
                let mut turn = Turn::empty();
                self.talk.start_over();
                self.follow_conversation(&mut turn);
                return self.turn(turn, clock);
            }
            Ask::Typed { text, composing } => return self.typed(text, composing, clock),
            Ask::Reply => return self.reply(clock),
            Ask::Respond { request, decision } => {
                return self.respond(request, decision, clock);
            }
            Ask::Woke => Input::Woke(time),
        };
        self.take([input], clock)
    }

    /// Takes in what the server streams of its projects and threads.
    pub fn shell(&mut self, item: ShellStreamItem, clock: Clock) -> Turn {
        self.said(Event::Shell(item), clock)
    }

    /// Takes in what the server streams of what it can run.
    pub fn config(&mut self, item: ConfigStreamEvent, clock: Clock) -> Turn {
        let Some(event) = Event::of_config(item) else {
            return self.turn(Turn::empty(), clock);
        };
        // Which project is the No project is known by it, so its badge can be another.
        self.list = None;
        self.said(event, clock)
    }

    /// Takes in what the server said to the call with this number.
    pub fn answer(&mut self, number: u32, said: &str, clock: Clock) -> Turn {
        self.answered(number, Ok(said), clock)
    }

    /// Takes in that the server did not do what the call with this number asked.
    pub fn failed(&mut self, number: u32, failure: Failure, clock: Clock) -> Turn {
        self.answered(number, Err(failure), clock)
    }

    fn answered(&mut self, number: u32, said: Result<&str, Failure>, clock: Clock) -> Turn {
        fn read<T: DeserializeOwned>(said: Option<&str>) -> Option<T> {
            said.and_then(|said| serde_json::from_str(said).ok())
        }
        let Some(asked) = self.asked.remove(&number) else {
            return self.turn(Turn::empty(), clock);
        };
        if let Some(command) = self.sent.remove(&number) {
            let failure = match said {
                Ok(said) => match (read(Some(said)), asked) {
                    (Some(DispatchResult { sequence }), Asked::Message(going)) => {
                        return self.went(going, sequence, clock);
                    }
                    (Some(DispatchResult { sequence }), _) => {
                        let taken = Event::CommandTaken(command.id().clone(), sequence);
                        return self.said(taken, clock);
                    }
                    // It took the command, and says so in a way that only a newer page reads.
                    (None, _) => return self.turn(Turn::empty(), clock),
                },
                Err(failure) => failure,
            };
            return self.not_done(asked, command, failure, clock);
        }
        let said = said.ok();
        let event = match asked {
            Asked::Messages(query) => match read(said) {
                Some(SearchThreadsResult { matches }) => Event::SearchResults(query, matches),
                // The list stays with what its titles have, as on the desktop.
                None => return self.turn(Turn::empty(), clock),
            },
            Asked::Page(thread, cursor) => {
                self.talk.page_came(&thread, &cursor, read(said));
                return self.take([], clock);
            }
            Asked::Item(thread) => {
                // One that is gone, or did not come, leaves the step as the stream has it.
                if let Some(GetTurnItemResult { item: Some(item) }) = read(said) {
                    self.talk.item_came(&thread, item);
                }
                return self.take([], clock);
            }
            Asked::Limits => Event::LimitsRefreshed(match said {
                Some(_) => Ok(()),
                // The page knows no reason to give.
                None => Err(String::new()),
            }),
            Asked::Status {
                request,
                folder: cwd,
                branch_alone: local_only,
            } => Event::GitStatus {
                request,
                cwd,
                local_only,
                result: read(said).ok_or_else(String::new),
            },
            // These are commands.
            Asked::Command(_) | Asked::Message(_) => return self.turn(Turn::empty(), clock),
        };
        self.said(event, clock)
    }

    /// Takes in an item of the stream with this number, which is one of [`Turn::streams`].
    pub fn streamed(&mut self, number: u32, item: &str, clock: Clock) -> serde_json::Result<Turn> {
        let input = match self.streams.get(&number) {
            Some(Stream::Conversation(thread)) => {
                self.talk.take(&thread.clone(), serde_json::from_str(item)?);
                None
            }
            Some(Stream::Output(thread, command)) => {
                let (thread, command) = (thread.clone(), command.clone());
                let frame = serde_json::from_str(item)?;
                self.talk.output_came(&thread, command, &frame);
                None
            }
            Some(Stream::Pressure(id)) => Some(Input::Watched {
                id: *id,
                said: Said::Pressure(Some(serde_json::from_str(item)?)),
            }),
            None => None,
        };
        Ok(self.take(input, clock))
    }

    /// Takes in that the server ended the stream with this number, while the connection is still
    /// up.
    pub fn ended(&mut self, number: u32, clock: Clock) -> Turn {
        let input = match self.streams.remove(&number) {
            Some(Stream::Conversation(thread)) => {
                self.talk.close(&thread);
                None
            }
            Some(Stream::Pressure(id)) => Some(Input::Watched {
                id,
                said: Said::Pressure(None),
            }),
            // A command's output ends with it.
            Some(Stream::Output(..)) | None => None,
        };
        self.take(input, clock)
    }

    /// Takes in what the server says, as the desktop's window does.
    fn said(&mut self, event: Event, clock: Clock) -> Turn {
        // What is left of it is for views that the page does not have.
        let (input, _) = route(self.server, event, true, clock.time);
        self.take(input, clock)
    }

    fn linked(&mut self, status: ConnectionStatus, clock: Clock) -> Turn {
        // Each connection is asked anew for what the page follows.
        self.streams.clear();
        self.connected = status == ConnectionStatus::Connected;
        let mut turn = Turn::empty();
        self.follow_conversation(&mut turn);
        self.send_again(&mut turn);
        let (input, _) = route(self.server, Event::Status(status), true, clock.time);
        self.take_into(turn, input, clock)
    }

    /// Follows the thread on screen in place of the one before, or none.
    fn follow_conversation(&mut self, turn: &mut Turn) {
        let gone = |stream: &Stream| matches!(stream, Stream::Conversation(_) | Stream::Output(..));
        let gone = self.streams.extract_if(|_, stream| gone(stream));
        turn.ended.extend(gone.map(|(number, _)| number));
        if let Some(thread) = self.talk.thread().cloned() {
            self.stream(Stream::Conversation(thread), turn);
        }
    }

    /// Has the page follow this, once it is connected.
    fn stream(&mut self, stream: Stream, turn: &mut Turn) {
        if !self.connected {
            return;
        }
        let (method, input) = match &stream {
            Stream::Conversation(thread) => (
                SUBSCRIBE_THREAD,
                value(SubscribeThreadInput {
                    thread_id: thread.clone(),
                    after_sequence: None,
                    request_completion_marker: Some(true),
                    accept_bounded_snapshot: Some(true),
                    accept_questions: Some(true),
                }),
            ),
            Stream::Output(thread, item) => (
                SUBSCRIBE_COMMAND_OUTPUT,
                value(SubscribeCommandOutputInput {
                    thread_id: thread.clone(),
                    item_id: item.clone(),
                }),
            ),
            Stream::Pressure(_) => (performance::SUBSCRIBE, value(Mode::Pressure)),
        };
        self.calls += 1;
        self.streams.insert(self.calls, stream);
        turn.streams.push(Call {
            number: self.calls,
            method: method.to_owned(),
            input,
        });
    }

    fn pair(&mut self, typed: &str, clock: Clock) -> Turn {
        let code = typed_code(typed).filter(|_| self.state.connect_form().can_pair());
        let Some(code) = code else {
            return self.turn(Turn::empty(), clock);
        };
        let steps = [Step::Pairing(true), Step::Say(None)];
        let mut turn = self.take(steps.map(Input::ConnectForm), clock);
        turn.pair = Some(code);
        turn
    }

    fn sign_in(&mut self, clock: Clock) -> Turn {
        self.server = ServerId::fresh();
        let followed = Input::ServerFollowed {
            key: self.origin.clone(),
            id: self.server,
            token: String::new(),
        };
        let shown = Input::ServerShown(self.origin.clone());
        let steps = [Step::Pairing(false), Step::Say(None)].map(Input::ConnectForm);
        self.take([followed, shown].into_iter().chain(steps), clock)
    }

    fn sign_out(&mut self, clock: Clock) -> Turn {
        // Another state has no draft, search or thread of who was signed in.
        let sidebar = self.state.sidebar_prefs().clone();
        let launch = launch(self.talk.locale(), self.active, sidebar);
        self.state = State::new(launch, self.began + clock.now);
        self.asked.clear();
        self.sent.clear();
        self.lost.clear();
        self.streams.clear();
        self.link = None;
        self.connected = false;
        self.operates = false;
        self.typed = Typed::nothing();
        self.puts = true;
        self.take([], clock)
    }

    /// What the menu of a row changes, by the same commands as the desktop's.
    fn change(&mut self, change: Change, thread: String, clock: Clock) -> Turn {
        let shell = self.state.servers().active().map(|server| server.shell());
        let command = shell.and_then(|shell| change.command(ThreadId(thread), shell));
        match command {
            Some(command) => self.take([Input::Send(Box::new(command), Origin::Sidebar)], clock),
            None => self.turn(Turn::empty(), clock),
        }
    }

    /// Takes these in as one update of the page.
    fn take(&mut self, inputs: impl IntoIterator<Item = Input>, clock: Clock) -> Turn {
        self.take_into(Turn::empty(), inputs, clock)
    }

    fn take_into(
        &mut self,
        mut turn: Turn,
        inputs: impl IntoIterator<Item = Input>,
        clock: Clock,
    ) -> Turn {
        let now = self.began + clock.now;
        for input in inputs {
            self.hear(input, now, &mut turn);
        }
        self.go_on_with_talk(now, &mut turn);
        self.go_on_with_draft(now, &mut turn);
        if self.state.lags() {
            self.hear(Input::UpdateEnded(clock.time), now, &mut turn);
        }
        self.turn(turn, clock)
    }

    fn hear(&mut self, input: Input, now: Instant, turn: &mut Turn) {
        let out = self.state.apply(input, now);
        self.carry_out(out, turn);
    }

    /// Has the conversation go where the state is, and tells the state what it says of itself.
    fn go_on_with_talk(&mut self, now: Instant, turn: &mut Turn) {
        if self.talk.follow(self.state.talk(Pane::Main)) {
            self.follow_conversation(turn);
        }
        self.show_talk();
        let told = self.talk.tell();
        if told.is_empty() {
            return;
        }
        for change in told {
            self.hear(Input::Talk(change), now, turn);
        }
        self.show_talk();
    }

    /// Gives the conversation what the state has of it.
    fn show_talk(&mut self) {
        // The page shows none beside it.
        let [shown, _] = self.state.shown().talks;
        self.talk.show(shown, self.state.composer_folder());
    }

    /// Notes what the page is to ask the server, and what it cannot do yet.
    fn carry_out(&mut self, out: Out, turn: &mut Turn) {
        let Out {
            requests,
            effects,
            // The page has one place to say that a command was refused.
            refused: _,
            // For what is left of the desktop's old code.
            changed: _,
            moved: _,
            reply,
        } = out;
        for request in requests {
            self.request(request, turn);
        }
        for effect in effects {
            self.field(&effect);
            turn.leave(left::effect(&effect));
        }
        turn.leave(reply.and_then(|reply| self.field_reply(reply)));
    }

    fn request(&mut self, request: Request, turn: &mut Turn) {
        match request {
            Request::Dispatch { command, .. } => {
                let asked = Asked::Command(Box::new(Refused::of(&command)));
                self.dispatch(asked, *command, turn);
            }
            Request::Send { send, .. } => self.send(send, turn),
            Request::SearchMessages { query, .. } => {
                let input = SearchThreadsInput {
                    query: query.clone(),
                };
                self.call(Asked::Messages(query), SEARCH_THREADS, input, turn);
            }
            Request::Watch {
                id,
                watch: Watch::Pressure,
                ..
            } => self.stream(Stream::Pressure(id), turn),
            Request::Limits {
                request: LimitsRequest::Refresh,
                ..
            } => {
                let input = RefreshProvidersInput::limits();
                self.call(Asked::Limits, REFRESH_PROVIDERS, input, turn);
            }
            Request::Git {
                request:
                    GitRequest::ReadStatus {
                        request,
                        folder,
                        branch_alone,
                    },
                ..
            } => {
                let input = StatusInput {
                    cwd: folder.clone(),
                    local_only: branch_alone,
                };
                let asked = Asked::Status {
                    request,
                    folder,
                    branch_alone,
                };
                self.call(asked, VCS_REFRESH_STATUS, input, turn);
            }
            request => turn.leave(left::request(&request)),
        }
    }

    fn call(&mut self, asked: Asked, method: &str, input: impl Serialize, turn: &mut Turn) {
        let number = self.ask(asked);
        turn.calls.push(Call {
            number,
            method: method.to_owned(),
            input: value(input),
        });
    }

    /// Gives the number that the answer comes with.
    fn ask(&mut self, asked: Asked) -> u32 {
        self.calls += 1;
        self.asked.insert(self.calls, asked);
        self.calls
    }

    /// Adds what the page shows otherwise now.
    fn turn(&mut self, mut turn: Turn, clock: Clock) -> Turn {
        let form = self.state.connect_form();
        let form = Form {
            pairing: form.is_pairing(),
            problem: form.error().map(str::to_owned),
        };
        turn.form = another(&mut self.form, form);
        let link = self.link_now();
        if link.is_some() {
            turn.link = another(&mut self.link, link).flatten();
        }
        let place = Place {
            thread: self.state.selected().map(|thread| thread.0.clone()),
            open: list::opened(&self.state, clock.time),
        };
        turn.place = another(&mut self.place, place);
        let list = self.state.sidebar(clock.time);
        if self.list.as_ref() != Some(&list) {
            let (rows, none_match) = list::rows(&list, &self.state);
            turn.none_match = another(&mut self.none_match, none_match);
            turn.list = list::splice(&self.rows, &rows);
            (self.list, self.rows) = (Some(list), rows);
        }
        let end = self.sight.end.min(self.rows.len());
        let sight = self.rows.get(self.sight.start..end).unwrap_or_default();
        let mut cards = HashMap::with_capacity(sight.len());
        for card in sight
            .iter()
            .filter_map(|row| list::card(&self.state, row, clock.time))
        {
            if self.cards.get(&card.thread) != Some(&card) {
                turn.cards.push(card.clone());
            }
            cards.insert(card.thread.clone(), card);
        }
        self.cards = cards;
        (turn.talk, turn.said) = self.talk.turn(clock.time);
        turn.typed = self.put_now();
        let composer = self.composer_now();
        turn.composer = another(&mut self.composer, composer);
        let wake = self.state.wakes().earliest();
        turn.wake = wake.duration_since(self.began).as_secs_f64() * 1000.;
        turn
    }

    /// How the connection is, while the browser has a session.
    fn link_now(&self) -> Option<Link> {
        Some(match self.state.servers().active()?.status() {
            ServerStatus::Connecting => Link::Connecting,
            ServerStatus::Loading => Link::Loading,
            ServerStatus::Connected => Link::Connected,
            ServerStatus::Disconnected(reason) => Link::Disconnected {
                reason: reason.to_owned(),
            },
            // The browser connects to where the page came from, encrypted or not.
            ServerStatus::Unencrypted => return None,
        })
    }
}

/// What is sent is made of texts and numbers, which always have a form. If one had none, the
/// server would refuse it.
fn value(input: impl Serialize) -> Value {
    serde_json::to_value(input).unwrap_or(Value::Null)
}

/// Keeps `now` as what the page has, and gives it if it is another.
fn another<T: Clone + PartialEq>(had: &mut T, now: T) -> Option<T> {
    (*had != now).then(|| {
        had.clone_from(&now);
        now
    })
}

impl Turn {
    fn empty() -> Self {
        Self {
            form: None,
            link: None,
            place: None,
            folded: None,
            list: None,
            none_match: None,
            pair: None,
            cards: Vec::new(),
            talk: None,
            said: None,
            composer: None,
            typed: None,
            calls: Vec::new(),
            pages: Vec::new(),
            streams: Vec::new(),
            ended: Vec::new(),
            wake: 0.,
            left: Vec::new(),
        }
    }

    fn leave(&mut self, what: Option<&str>) {
        self.left.extend(what.map(str::to_owned));
    }
}

#[cfg(test)]
mod talk_tests;
#[cfg(test)]
mod tests;
