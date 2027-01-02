//! Keeps the state for a page, as the desktop's workspace does for its window.

use std::collections::HashMap;
use std::ops::Range;
use std::path::PathBuf;
use std::time::Duration;

use jiff::Timestamp;
use serde::Serialize;
use serde::de::DeserializeOwned;
use serde_json::Value;
use tern_connections::servers::ServerKey;
use tern_core::Instant;
use tern_core::panel::{PanelMode, ToolLayout};
use tern_l10n::Locale;
use tern_notifications::badge::Badge;
use tern_notifications::mutes::Mutes;
use tern_protocol::command::{DISPATCH_COMMAND, DispatchResult};
use tern_protocol::ids::{CommandId, ThreadId};
use tern_protocol::search::{SEARCH_THREADS, SearchThreadsInput, SearchThreadsResult};
use tern_protocol::server::ConfigStreamEvent;
use tern_protocol::shell::ShellStreamItem;
use tern_providers::claude_auto_switch::Rules;
use tern_providers::claude_homes::Homes;
use tern_providers::model_options::RememberedOptions;
use tern_sidebar::awaited::Origin;
use tern_sidebar::menus::Change;
use tern_sidebar::rows::List;
use tern_state::{
    AccountPrefs, Click, Input, Launch, Link, Out, PanelPrefs, Request, ServerId, SidebarChange,
    SidebarPrefs, State,
};

use crate::wire::{Ask, Call, Card, Opening, Row, Shelf, Turn};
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
    server: ServerId,
    /// What the state listed last, and the rows of it that the page has. There is no list
    /// while the rows have to be worked out again, whatever the next one is.
    list: Option<List<ServerKey>>,
    rows: Vec<Row>,
    /// Which of these the page shows, and the cards it has for them by their threads.
    sight: Range<usize>,
    cards: HashMap<String, Card>,
    /// What the server was asked and did not answer yet, by the number of the call.
    asked: HashMap<u32, Asked>,
    calls: u32,
}

/// Which input the answer of the server is.
enum Asked {
    Command(CommandId),
    Messages(String),
}

impl Desk {
    pub fn new(opening: Opening, clock: Clock) -> Self {
        let began = Instant::now();
        let locale = if opening.korean {
            Locale::Korean
        } else {
            Locale::English
        };
        let launch = Launch {
            locale,
            active: true,
            drawer_was_open: false,
            thread_panel_open: false,
            panel: PanelPrefs {
                hidden: ToolLayout::default(),
                mode: PanelMode::Collapsed,
            },
            auto_save: true,
            model_options: RememberedOptions::default(),
            // A page has no home folder and switches no account.
            claude_homes: Homes {
                home: PathBuf::new(),
                profiles: None,
                default_home: None,
                config_dir: None,
            },
            accounts: AccountPrefs {
                rules: Rules {
                    on: false,
                    return_to_higher: false,
                },
                own_server: String::new(),
            },
            muted: Mutes::default(),
            unseen: Badge::default(),
            sidebar: SidebarPrefs::default(),
            // A page shows no devices.
            auto_float: false,
        };
        let now = began + clock.now;
        let mut state = State::new(launch, now);
        let (key, id) = (ServerKey(opening.origin), ServerId::fresh());
        let followed = Input::ServerFollowed {
            key: key.clone(),
            id,
            token: String::new(),
        };
        // Neither leads to anything while nothing is known of the server.
        let _ = state.apply(followed, now);
        let _ = state.apply(Input::ServerShown(key), now);
        Self {
            state,
            began,
            server: id,
            list: None,
            rows: Vec::new(),
            sight: 0..0,
            cards: HashMap::new(),
            asked: HashMap::new(),
            calls: 0,
        }
    }

    /// Takes in what the user or the connection did.
    pub fn apply(&mut self, ask: Ask, clock: Clock) -> Turn {
        let (server, time) = (self.server, clock.time);
        let linked = |link| Input::Linked { server, link };
        let input = match ask {
            Ask::Connecting => linked(Link::Connecting),
            Ask::Connected => linked(Link::Connected),
            Ask::Disconnected { reason } => linked(Link::Disconnected(reason)),
            Ask::Open { thread } => Input::Sidebar(SidebarChange::Clicked {
                thread: ThreadId(thread),
                click: Click::Open,
                time,
            }),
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
                Input::Sidebar(SidebarChange::Prefs(prefs))
            }
            Ask::Unfold { shelf } => Input::Sidebar(SidebarChange::ToggleShelf(match shelf {
                Shelf::Snoozed => tern_sidebar::Shelf::Snoozed,
                Shelf::Settled => tern_sidebar::Shelf::Settled,
            })),
            Ask::Search { query } => Input::Sidebar(SidebarChange::Search(query)),
            Ask::Sight { start, end } => {
                self.sight = start..end;
                return self.turn(Turn::empty(), clock);
            }
            Ask::Woke => Input::Woke(time),
        };
        self.take(input, clock)
    }

    /// Takes in what the server streams of its projects and threads.
    pub fn shell(&mut self, item: ShellStreamItem, clock: Clock) -> Turn {
        let (server, time) = (self.server, clock.time);
        self.take(Input::Shell { server, item, time }, clock)
    }

    /// Takes in what the server streams of what it can run.
    pub fn config(&mut self, event: ConfigStreamEvent, clock: Clock) -> Turn {
        let (server, time) = (self.server, clock.time);
        let input = match event {
            ConfigStreamEvent::Snapshot { config } => Input::Config {
                server,
                config,
                time,
            },
            ConfigStreamEvent::ProviderStatuses { payload } => Input::Providers {
                server,
                providers: payload.providers,
                time,
            },
            ConfigStreamEvent::SettingsUpdated { payload } => Input::Settings {
                server,
                settings: Box::new(payload.settings),
            },
            ConfigStreamEvent::Other => return self.turn(Turn::empty(), clock),
        };
        // Which project is the No project is known by it, so its badge can be another.
        self.list = None;
        self.take(input, clock)
    }

    /// Takes in what the server said to the call with this number, or that it refused it
    /// or can no longer answer.
    pub fn answer(&mut self, number: u32, said: Option<&str>, clock: Clock) -> Turn {
        fn read<T: DeserializeOwned>(said: Option<&str>) -> Option<T> {
            said.and_then(|said| serde_json::from_str(said).ok())
        }
        let (server, time) = (self.server, clock.time);
        let input = match self.asked.remove(&number) {
            Some(Asked::Command(command)) => Input::CommandAnswered {
                server,
                command,
                taken: read(said).map(|DispatchResult { sequence }| sequence),
                time,
            },
            Some(Asked::Messages(query)) => match read(said) {
                Some(SearchThreadsResult { matches }) => Input::Sidebar(SidebarChange::Found {
                    server,
                    query,
                    matches,
                }),
                // The list stays with what its titles have, as on the desktop.
                None => return self.turn(Turn::empty(), clock),
            },
            None => return self.turn(Turn::empty(), clock),
        };
        self.take(input, clock)
    }

    /// What the menu of a row changes, by the same commands as the desktop's.
    fn change(&mut self, change: Change, thread: String, clock: Clock) -> Turn {
        let shell = self.state.servers().active().map(|server| server.shell());
        let command = shell.and_then(|shell| change.command(ThreadId(thread), shell));
        match command {
            Some(command) => self.take(Input::Send(Box::new(command), Origin::Sidebar), clock),
            None => self.turn(Turn::empty(), clock),
        }
    }

    fn take(&mut self, input: Input, clock: Clock) -> Turn {
        let now = self.began + clock.now;
        let mut turn = Turn::empty();
        let out = self.state.apply(input, now);
        self.carry_out(out, &mut turn);
        // Every call is an update of the page by itself.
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
                let asked = Asked::Command(command.id().clone());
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
        let list = self.state.sidebar(clock.time);
        if self.list.as_ref() != Some(&list) {
            let rows = list::rows(&list, &self.state);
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
}

impl Turn {
    fn empty() -> Self {
        Self {
            list: None,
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
