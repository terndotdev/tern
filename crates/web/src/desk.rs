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
use tern_protocol::command::{DISPATCH_COMMAND, DispatchResult};
use tern_protocol::ids::ThreadId;
use tern_protocol::search::{SEARCH_THREADS, SearchThreadsInput, SearchThreadsResult};
use tern_protocol::server::ConfigStreamEvent;
use tern_protocol::shell::ShellStreamItem;
use tern_providers::model_options::RememberedOptions;
use tern_sidebar::awaited::Origin;
use tern_sidebar::menus::Change;
use tern_sidebar::rows::List;
use tern_state::{
    Click, Input, Launch, Out, PanelPrefs, Request, ServerId, ServerStatus, SidebarChange,
    SidebarPrefs, State, route,
};

use crate::wire::{Ask, Call, Card, Form, Link, Opening, Place, Row, Shelf, Turn, Words};
use crate::{left, list};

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
}

/// What is told if the server does not do it, or what it was asked for.
enum Asked {
    Command(Box<Refused>),
    Messages(String),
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

impl Desk {
    /// One that follows no server until the browser has a session.
    pub fn new(opening: Opening, clock: Clock) -> Self {
        let began = Instant::now();
        let launch = Launch {
            locale: locale(opening.korean),
            active: true,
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
            sidebar: SidebarPrefs {
                collapsed: opening.folded.into_iter().collect(),
                ..SidebarPrefs::default()
            },
            // A page shows no devices.
            auto_float: false,
        };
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
            Ask::SignedIn => return self.sign_in(clock),
            Ask::SignedOut => return self.sign_out(clock),
            Ask::Connecting => return self.linked(ConnectionStatus::Connecting, clock),
            Ask::Connected => return self.linked(ConnectionStatus::Connected, clock),
            Ask::Disconnected { reason } => {
                return self.linked(ConnectionStatus::Disconnected(reason), clock);
            }
            Ask::Active { active } => Input::Activated(active),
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

    /// Takes in what the server said to the call with this number, or that it refused it
    /// or can no longer answer.
    pub fn answer(&mut self, number: u32, said: Option<&str>, clock: Clock) -> Turn {
        fn read<T: DeserializeOwned>(said: Option<&str>) -> Option<T> {
            said.and_then(|said| serde_json::from_str(said).ok())
        }
        let event = match self.asked.remove(&number) {
            Some(Asked::Command(refused)) => match (read(said), &refused.command) {
                (Some(DispatchResult { sequence }), Some(command)) => {
                    Event::CommandTaken(command.clone(), sequence)
                }
                // The page knows no reason to give.
                _ => Event::CommandFailed(*refused, String::new()),
            },
            Some(Asked::Messages(query)) => match read(said) {
                Some(SearchThreadsResult { matches }) => Event::SearchResults(query, matches),
                // The list stays with what its titles have, as on the desktop.
                None => return self.turn(Turn::empty(), clock),
            },
            None => return self.turn(Turn::empty(), clock),
        };
        self.said(event, clock)
    }

    /// Takes in what the server says, as the desktop's window does.
    fn said(&mut self, event: Event, clock: Clock) -> Turn {
        // What is left of it is for views that the page does not have.
        let (input, _) = route(self.server, event, true, clock.time);
        self.take(input, clock)
    }

    fn linked(&mut self, status: ConnectionStatus, clock: Clock) -> Turn {
        self.said(Event::Status(status), clock)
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
        self.asked.clear();
        self.link = None;
        let search = Input::Sidebar(SidebarChange::Search(String::new()));
        let dropped = Input::ServerDropped(self.origin.clone());
        self.take([Input::ServerLeft, dropped, search], clock)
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
        let now = self.began + clock.now;
        let mut turn = Turn::empty();
        for input in inputs {
            let out = self.state.apply(input, now);
            self.carry_out(out, &mut turn);
        }
        if self.state.lags() {
            let out = self.state.apply(Input::UpdateEnded(clock.time), now);
            self.carry_out(out, &mut turn);
        }
        self.turn(turn, clock)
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
            turn.leave(left::effect(&effect));
        }
        turn.leave(reply.map(|_| "reply"));
    }

    fn request(&mut self, request: Request, turn: &mut Turn) {
        match request {
            Request::Dispatch { command, .. } => {
                let asked = Asked::Command(Box::new(Refused::of(&command)));
                self.call(asked, DISPATCH_COMMAND, command, turn);
            }
            Request::SearchMessages { query, .. } => {
                let input = SearchThreadsInput {
                    query: query.clone(),
                };
                self.call(Asked::Messages(query), SEARCH_THREADS, input, turn);
            }
            request => turn.leave(left::request(&request)),
        }
    }

    fn call(&mut self, asked: Asked, method: &str, input: impl Serialize, turn: &mut Turn) {
        self.calls += 1;
        self.asked.insert(self.calls, asked);
        turn.calls.push(Call {
            number: self.calls,
            method: method.to_owned(),
            // What is sent is made of texts and numbers, which always have a form. If one had
            // none, the server would refuse it.
            input: serde_json::to_value(input).unwrap_or(Value::Null),
        });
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
            calls: Vec::new(),
            wake: 0.,
            left: Vec::new(),
        }
    }

    fn leave(&mut self, what: Option<&str>) {
        self.left.extend(what.map(str::to_owned));
    }
}

#[cfg(test)]
mod tests;
