use jiff::tz;
use serde_json::json;
use tern_core::testing::thread;

use super::*;
use crate::wire::{Blank, Decision, Detail, Older, TalkRow, TalkSplice};

/// A page on the thread `t` of a server, with the rows as the page holds them.
struct Page {
    desk: Desk,
    rows: Vec<TalkRow>,
    talk: Option<crate::wire::Talk>,
    composer: Option<Composer>,
    /// What the text field of the page has.
    field: String,
    now: Duration,
}

impl Page {
    fn new() -> Self {
        let opening = Opening {
            origin: "ws://server.example".into(),
            korean: false,
            folded: Vec::new(),
        };
        let now = Duration::from_secs(5);
        let time = Timestamp::UNIX_EPOCH;
        let mut page = Self {
            desk: Desk::new(opening, |_| tz::offset(9), Clock { now, time }),
            rows: Vec::new(),
            talk: None,
            composer: None,
            field: String::new(),
            now,
        };
        page.ask(Ask::SignedIn { operates: true });
        page
    }

    /// One whose server lists the threads `t` and `u` and which is on `t`, with its stream.
    fn on_thread() -> (Self, u32) {
        let mut page = Self::new();
        page.ask(Ask::Go {
            thread: Some("t".into()),
        });
        let turn = page.ask(Ask::Connected);
        let stream = followed(&turn, SUBSCRIBE_THREAD);
        page.list();
        (page, stream)
    }

    fn list(&mut self) {
        let at = "1970-01-01T00:00:00Z";
        let project = json!({
            "id": "project", "title": "Harbor", "workspaceRoot": "/harbor",
            "createdAt": at, "updatedAt": at,
        });
        let snapshot = tern_protocol::shell::ShellSnapshot {
            schema_version: 2,
            snapshot_sequence: 1,
            projects: vec![serde_json::from_value(project).unwrap()],
            threads: ["t", "u"].map(|id| thread(id, "project", id, at)).into(),
        };
        let clock = self.clock();
        let item = ShellStreamItem::Snapshot {
            snapshot,
            resolved_repository_identity_roots: None,
        };
        let turn = self.desk.shell(item, clock);
        self.show(turn);
    }

    fn clock(&self) -> Clock {
        let time = Timestamp::UNIX_EPOCH;
        Clock {
            now: self.now,
            time,
        }
    }

    fn ask(&mut self, ask: Ask) -> Turn {
        let turn = self.desk.apply(ask, self.clock());
        self.show(turn)
    }

    fn send(&mut self, stream: u32, item: Value) -> Turn {
        let clock = self.clock();
        let turn = self.desk.streamed(stream, &item.to_string(), clock);
        self.show(turn.unwrap())
    }

    fn answer(&mut self, number: u32, said: Value) -> Turn {
        let turn = self.desk.answer(number, &said.to_string(), self.clock());
        self.show(turn)
    }

    fn fail(&mut self, number: u32, failure: Failure) -> Turn {
        let turn = self.desk.failed(number, failure, self.clock());
        self.show(turn)
    }

    /// The user types this.
    fn types(&mut self, text: &str) -> Turn {
        self.field = text.to_owned();
        self.ask(Ask::Typed {
            text: text.to_owned(),
            composing: false,
        })
    }

    /// The one command that the page is to send, by its number.
    fn sends(&mut self, ask: Ask) -> (u32, Value) {
        command(&self.ask(ask))
    }

    fn show(&mut self, turn: Turn) -> Turn {
        if let Some(TalkSplice {
            start,
            removed,
            rows,
        }) = &turn.said
        {
            self.rows.splice(*start..start + removed, rows.clone());
        }
        if let Some(talk) = &turn.talk {
            self.talk = Some(talk.clone());
        }
        if let Some(composer) = &turn.composer {
            self.composer = Some(composer.clone());
        }
        if let Some(typed) = &turn.typed {
            self.field.clone_from(typed);
        }
        turn
    }

    fn talk(&self) -> &crate::wire::Talk {
        self.talk.as_ref().unwrap()
    }

    /// The texts of the messages.
    fn texts(&self) -> Vec<&str> {
        let texts = self.rows.iter().filter_map(|row| match row {
            TalkRow::Message { text, .. } => Some(text.as_str()),
            _ => None,
        });
        texts.collect()
    }

    /// What the one step that shows has to show.
    fn step(&self) -> &crate::wire::Step {
        let mut steps = self.rows.iter().filter_map(|row| match row {
            TalkRow::Steps { steps, .. } => Some(steps),
            _ => None,
        });
        &steps.next().unwrap()[0]
    }
}

/// The one command that `turn` has the page send, by its number.
fn command(turn: &Turn) -> (u32, Value) {
    let mut calls = turn
        .calls
        .iter()
        .filter(|call| call.method == DISPATCH_COMMAND);
    let call = calls.next().unwrap();
    assert!(calls.next().is_none(), "{:?}", turn.calls);
    (call.number, call.input.clone())
}

/// The number of the one stream of this `method` that `turn` has the page follow.
fn followed(turn: &Turn, method: &str) -> u32 {
    let mut streams = turn.streams.iter().filter(|call| call.method == method);
    let number = streams.next().unwrap().number;
    assert!(streams.next().is_none(), "{:?}", turn.streams);
    number
}

fn item(position: usize, id: &str, content: Value) -> Value {
    let mut item = json!({
        "id": id, "threadId": "t", "runId": "r", "ordinal": position, "status": "completed",
    });
    for (key, value) in content.as_object().unwrap() {
        item[key] = value.clone();
    }
    json!({
        "position": position, "visibility": "local",
        "sourceThreadId": "t", "sourceItemId": id, "item": item,
    })
}

fn answer(position: usize, text: &str) -> Value {
    let content = json!({ "type": "assistant_message", "messageId": text, "text": text });
    item(position, text, content)
}

fn snapshot(items: Vec<Value>, cursor: Option<&str>) -> Value {
    json!({
        "kind": "snapshot", "snapshotSequence": 1,
        "projection": {
            "thread": { "id": "t" }, "runs": [], "messages": [], "visibleTurnItems": items,
            "attempts": [], "runtimeRequests": [], "turnItems": [],
        },
        "historyCursor": cursor, "hasMoreHistory": cursor.is_some(),
    })
}

#[test]
fn the_thread_on_screen_is_followed_once_connected_and_another_takes_its_place() {
    let mut page = Page::new();
    let go = |thread: &str| Ask::Go {
        thread: Some(thread.into()),
    };
    assert_eq!(page.ask(go("t")).streams, []);
    let turn = page.ask(Ask::Connected);
    let first = followed(&turn, SUBSCRIBE_THREAD);
    assert_eq!(turn.streams[0].input["threadId"], "t");
    assert_eq!(page.talk().blank, Some(Blank::Loading));
    page.list();
    page.send(first, snapshot(vec![answer(0, "One.")], None));
    assert_eq!(page.texts(), ["One."]);

    let turn = page.ask(go("u"));
    assert_eq!(turn.ended, [first]);
    assert_ne!(followed(&turn, SUBSCRIBE_THREAD), first);
    assert!(page.rows.is_empty());
    // What is still on its way of the one before is nobody's.
    page.send(first, snapshot(vec![answer(0, "One.")], None));
    assert!(page.rows.is_empty());
    let turn = page.ask(Ask::Go { thread: None });
    assert!(turn.streams.is_empty() && turn.ended.len() == 1);
}

#[test]
fn a_conversation_stays_while_its_connection_comes_back() {
    let (mut page, stream) = Page::on_thread();
    page.send(stream, snapshot(vec![answer(0, "One.")], None));
    page.ask(Ask::Disconnected {
        reason: "offline".into(),
    });
    page.ask(Ask::Connecting);
    let again = followed(&page.ask(Ask::Connected), SUBSCRIBE_THREAD);
    assert_eq!(page.texts(), ["One."]);
    assert_eq!(page.talk().blank, None);
    page.send(
        again,
        snapshot(vec![answer(0, "One."), answer(1, "Two.")], None),
    );
    assert_eq!(page.texts(), ["One.", "Two."]);
}

#[test]
fn a_stream_that_the_server_ends_says_so_until_it_is_read_again() {
    let (mut page, stream) = Page::on_thread();
    let clock = page.clock();
    let turn = page.desk.ended(stream, clock);
    page.show(turn);
    assert!(page.talk().closed.is_some());
    assert!(matches!(page.talk().blank, Some(Blank::NotLoaded { .. })));
    let again = followed(&page.ask(Ask::Reread), SUBSCRIBE_THREAD);
    assert_eq!(
        (&page.talk().closed, &page.talk().blank),
        (&None, &Some(Blank::Loading))
    );
    page.send(again, snapshot(Vec::new(), None));
    assert!(matches!(page.talk().blank, Some(Blank::NoMessages { .. })));
}

#[test]
fn earlier_rows_come_before_those_there_are_and_can_be_asked_for_again() {
    let (mut page, stream) = Page::on_thread();
    page.send(stream, snapshot(vec![answer(5, "Two.")], Some("before")));
    assert_eq!(page.talk().older, Older::Rows);
    let turn = page.ask(Ask::Older);
    let wanted = (turn.pages[0].thread.as_str(), turn.pages[0].cursor.as_str());
    assert_eq!(wanted, ("t", "before"));
    assert!(page.ask(Ask::Older).pages.is_empty(), "one is on its way");
    page.fail(turn.pages[0].number, Failure::Lost);
    assert_eq!(page.talk().older, Older::Failed);

    let turn = page.ask(Ask::Older);
    let earlier = json!({
        "items": [answer(1, "One.")], "nextCursor": null, "hasMoreHistory": false,
    });
    page.answer(turn.pages[0].number, earlier);
    assert_eq!(page.texts(), ["One.", "Two."]);
    assert_eq!(page.talk().older, Older::Nothing);
}

#[test]
fn a_step_shows_what_it_lacked_once_the_server_sent_it() {
    let (mut page, stream) = Page::on_thread();
    let command = |output: Value| {
        let content = json!({
            "type": "command_execution", "input": "cargo test", "output": output,
            "outputOmitted": output.is_null(), "exitCode": 0,
        });
        item(0, "c", content)
    };
    page.send(stream, snapshot(vec![command(Value::Null)], None));
    let open = || Ask::FoldStep { step: "c".into() };
    assert!(page.step().opens && page.step().open.is_none());
    let turn = page.ask(open());
    let call = &turn.calls[0];
    assert_eq!(
        (call.method.as_str(), &call.input["itemId"]),
        (GET_TURN_ITEM, &json!("c"))
    );
    let shown = |page: &Page| page.step().open.clone().unwrap();
    assert!(matches!(shown(&page)[1], Detail::Note { .. }));
    let whole = command("3 passed".into())["item"].take();
    page.answer(call.number, json!({ "item": whole }));
    let code = |text: &str| Detail::Code { text: text.into() };
    assert_eq!(shown(&page), [code("$ cargo test"), code("3 passed")]);

    page.ask(open());
    assert_eq!(page.step().open, None);
    assert!(page.ask(open()).calls.is_empty(), "it is there already");
}

#[test]
fn the_output_of_a_running_command_streams_while_it_is_open() {
    let (mut page, stream) = Page::on_thread();
    let content = json!({
        "type": "command_execution", "input": "cargo test", "status": "running",
    });
    page.send(stream, snapshot(vec![item(0, "c", content)], None));
    let turn = page.ask(Ask::FoldStep { step: "c".into() });
    let output = followed(&turn, SUBSCRIBE_COMMAND_OUTPUT);
    for text in ["one\n", "two"] {
        let frame = json!({ "kind": "append", "text": text, "running": true, "truncated": false });
        page.send(output, frame);
    }
    let shown = page.step().open.clone().unwrap();
    let text = "one\ntwo".to_owned();
    assert_eq!(shown.last(), Some(&Detail::Code { text }));
    // It is of the thread, and goes with it.
    let turn = page.ask(Ask::Go { thread: None });
    assert_eq!(turn.ended.len(), 2);
}

#[test]
fn an_approval_gives_its_choices_while_the_agent_can_hear_one() {
    let (mut page, stream) = Page::on_thread();
    let mut asks = snapshot(vec![answer(0, "One.")], None);
    for (kind, open) in [("live", true), ("not_resumable", false)] {
        asks["projection"]["runtimeRequests"] = json!([{
            "id": "ask", "kind": "command", "status": "pending",
            "responseCapability": { "type": kind },
        }]);
        page.send(stream, asks.clone());
        let Some(TalkRow::Approval {
            choices,
            more,
            open: can,
            ..
        }) = page.rows.last()
        else {
            panic!("{:?}", page.rows);
        };
        let decisions: Vec<_> = choices.iter().map(|choice| choice.decision).collect();
        assert_eq!(decisions, [Decision::Decline, Decision::Accept]);
        assert_eq!((more.len(), *can), (2, open), "{kind}");
    }
}

#[test]
fn an_answer_that_closes_its_response_says_when_by_the_clocks_of_the_page() {
    let (mut page, stream) = Page::on_thread();
    let mut first = answer(0, "One.");
    let mut last = answer(1, "Two.");
    for written in [&mut first, &mut last] {
        written["item"]["updatedAt"] = "1970-01-01T05:04:00Z".into();
    }
    page.send(stream, snapshot(vec![first, last], None));
    let times = page.rows.iter().filter_map(|row| match row {
        TalkRow::Message { time, .. } => Some(time.as_deref()),
        _ => None,
    });
    let times: Vec<_> = times.collect();
    assert_eq!(times, [None, Some("2:04 PM")]);
}

/// A page on a thread that says one thing and is ready for a reply.
fn ready() -> (Page, u32) {
    let (mut page, stream) = Page::on_thread();
    let clock = page.clock();
    let turn = page.desk.shell(ShellStreamItem::Synchronized, clock);
    page.show(turn);
    page.send(stream, snapshot(vec![answer(0, "One.")], None));
    page.send(stream, json!({ "kind": "synchronized" }));
    assert_eq!(page.composer.as_ref().unwrap().blocked, None);
    (page, stream)
}

fn taken() -> Value {
    json!({ "sequence": 5 })
}

#[test]
fn a_reply_shows_at_once_and_is_the_servers_once_that_has_it() {
    let (mut page, stream) = ready();
    page.types("Go on");
    let (number, sent) = page.sends(Ask::Reply);
    assert_eq!(
        (&sent["type"], &sent["text"]),
        (&json!("message.dispatch"), &json!("Go on"))
    );
    assert_eq!(page.field, "");
    assert_eq!(page.texts(), ["One.", "Go on"]);
    assert!(matches!(page.rows.last(), Some(TalkRow::Working { .. })));
    assert!(page.ask(Ask::Reply).calls.is_empty(), "nothing is typed");

    page.answer(number, taken());
    let content = json!({
        "type": "user_message", "messageId": sent["messageId"], "inputIntent": "turn_start",
        "text": "Go on",
    });
    let items = vec![answer(0, "One."), item(1, "theirs", content)];
    page.send(stream, snapshot(items, None));
    assert_eq!(page.texts(), ["One.", "Go on"]);
}

#[test]
fn what_the_server_refused_is_back_under_what_was_typed_since() {
    let (mut page, _) = ready();
    page.types("Go on");
    let (number, _) = page.sends(Ask::Reply);
    page.types("And then");
    let reason = "It is full.".to_owned();
    page.fail(number, Failure::Refused { reason });
    assert_eq!(page.field, "And then\n\nGo on");
    assert_eq!(page.texts(), ["One."]);
    let failed = page.composer.clone().unwrap().failed.unwrap();
    assert!(failed.contains("It is full."), "{failed}");
    page.sends(Ask::Reply);
    assert_eq!(page.composer.as_ref().unwrap().failed, None);
}

#[test]
fn what_came_back_waits_while_an_input_method_composes() {
    let (mut page, _) = ready();
    page.types("Go on");
    let (number, _) = page.sends(Ask::Reply);
    let typed = |composing| Ask::Typed {
        text: "하".into(),
        composing,
    };
    page.ask(typed(true));
    let reason = String::from("No.");
    assert_eq!(page.fail(number, Failure::Refused { reason }).typed, None);
    page.ask(typed(false));
    assert_eq!(page.field, "하\n\nGo on");
}

#[test]
fn a_command_goes_again_as_the_same_one_where_nobody_knows_its_end() {
    let (mut page, _) = ready();
    page.types("Go on");
    let (number, sent) = page.sends(Ask::Reply);
    page.ask(Ask::Disconnected {
        reason: "offline".into(),
    });
    assert!(page.fail(number, Failure::Lost).calls.is_empty());
    assert_eq!(page.texts(), ["One.", "Go on"]);
    let (again, same) = command(&page.ask(Ask::Connected));
    assert_eq!(same, sent);
    assert_ne!(again, number);
    page.answer(again, taken());
    assert!(page.ask(Ask::Connected).calls.is_empty());
}

#[test]
fn each_thread_keeps_what_was_typed_to_it_until_the_user_signs_out() {
    let (mut page, _) = ready();
    let go = |thread: &str| Ask::Go {
        thread: Some(thread.into()),
    };
    page.types("To t");
    page.ask(go("u"));
    assert_eq!(page.field, "");
    page.types("To u");
    page.ask(go("t"));
    assert_eq!(page.field, "To t");
    page.ask(go("u"));
    assert_eq!(page.field, "To u");

    page.ask(Ask::SignedOut);
    assert_eq!(page.field, "");
    page.ask(Ask::SignedIn { operates: true });
    page.ask(go("t"));
    assert_eq!(page.field, "");
}

#[test]
fn nothing_goes_where_the_thread_cannot_take_it() {
    let (mut page, stream) = ready();
    let blocked = |page: &Page| page.composer.as_ref().unwrap().blocked;
    page.types("/side why");
    assert_eq!(blocked(&page), Some(Blocked::SideChat));
    page.types("Go on");
    assert_eq!(blocked(&page), None);

    let mut away = snapshot(vec![answer(0, "One.")], None);
    away["projection"]["thread"]["archivedAt"] = "1970-01-01T00:00:00Z".into();
    page.send(stream, away);
    assert_eq!(blocked(&page), Some(Blocked::PutAway));
    page.ask(Ask::Disconnected {
        reason: "offline".into(),
    });
    assert_eq!(blocked(&page), Some(Blocked::NotConnected));
    assert!(page.ask(Ask::Reply).calls.is_empty());
    assert_eq!(page.field, "Go on");
}

#[test]
fn a_session_that_may_only_read_says_so_and_sends_nothing() {
    let (mut page, _) = ready();
    page.types("Go on");
    let (number, _) = page.sends(Ask::Reply);
    page.fail(number, Failure::Forbidden);
    let composer = page.composer.clone().unwrap();
    assert_eq!(
        (composer.blocked, composer.failed),
        (Some(Blocked::ReadOnly), None)
    );
    assert_eq!(page.field, "Go on");
    assert!(page.ask(Ask::Reply).calls.is_empty());
}

#[test]
fn an_approval_is_answered_once_and_a_reply_declines_it_first() {
    let (mut page, stream) = ready();
    let mut asks = snapshot(vec![answer(0, "One.")], None);
    asks["projection"]["runtimeRequests"] = json!([{
        "id": "ask", "kind": "command", "status": "pending",
        "responseCapability": { "type": "live" },
    }]);
    page.send(stream, asks);
    let respond = || Ask::Respond {
        request: "ask".into(),
        decision: Decision::Accept,
    };
    let can = |page: &Page| match page.rows.last() {
        Some(TalkRow::Approval { open, .. }) => *open,
        row => panic!("{row:?}"),
    };
    let (number, sent) = page.sends(respond());
    assert_eq!(
        (&sent["requestId"], &sent["decision"]),
        (&json!("ask"), &json!("accept"))
    );
    assert!(!can(&page) && page.ask(respond()).calls.is_empty());
    let reason = "Gone.".to_owned();
    page.fail(number, Failure::Refused { reason });
    assert!(can(&page) && page.composer.as_ref().unwrap().failed.is_some());

    assert!(page.composer.as_ref().unwrap().declines.is_some());
    page.types("Do it another way");
    let (declines, first) = page.sends(Ask::Reply);
    assert_eq!(first["decision"], "decline");
    let (_, then) = command(&page.answer(declines, taken()));
    assert_eq!(then["text"], "Do it another way");
}
