use jiff::tz;
use serde_json::json;
use tern_core::testing::thread;

use super::*;
use crate::wire::{Blank, Detail, Older, TalkRow, TalkSplice};

/// A page on the thread `t` of a server, with the rows as the page holds them.
struct Page {
    desk: Desk,
    rows: Vec<TalkRow>,
    talk: Option<crate::wire::Talk>,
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
            now,
        };
        page.ask(Ask::SignedIn);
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

    fn answer(&mut self, number: u32, said: Option<Value>) -> Turn {
        let said = said.map(|said| said.to_string());
        let turn = self.desk.answer(number, said.as_deref(), self.clock());
        self.show(turn)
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
    page.answer(turn.pages[0].number, None);
    assert_eq!(page.talk().older, Older::Failed);

    let turn = page.ask(Ask::Older);
    let earlier = json!({
        "items": [answer(1, "One.")], "nextCursor": null, "hasMoreHistory": false,
    });
    page.answer(turn.pages[0].number, Some(earlier));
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
    page.answer(call.number, Some(json!({ "item": whole })));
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
        let decisions: Vec<_> = choices.iter().map(|choice| &*choice.decision).collect();
        assert_eq!(decisions, ["decline", "accept"]);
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
